#!/usr/bin/env python3
"""Physical dual-machine acceptance test harness for LANLink.

This script coordinates two self-hosted CI runners (Mac and Windows) on the same LAN
to perform a bilateral pairing, message exchange, and file transfer test. It uses a
shared filesystem directory for rendezvous and coordination, without exposing the
loopback management HTTP API on the LAN.
"""

import argparse
import hashlib
import http.client
import json
import os
import platform
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import zipfile
from pathlib import Path
from urllib.parse import urlencode

API = "/api/v1"
MIB = 1024 * 1024
HTTP_TIMEOUT = 4
READ_LIMIT = 8 * MIB


class TestFailed(RuntimeError):
    pass


def require(condition, reason):
    if not condition:
        raise TestFailed(reason)


def wait_for(description, observe, ready, timeout, interval=0.2):
    deadline = time.monotonic() + timeout
    while True:
        last = observe()
        if ready(last):
            return last
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise TestFailed(f"Timed out waiting for {description}. Last value: {last!r}")
        time.sleep(min(interval, remaining))


class Agent:
    def __init__(self, label, install_dir, data_dir, log_path, http_port, tcp_port, timeout):
        self.label = label
        self.install_dir = Path(install_dir)
        self.data_dir = Path(data_dir)
        self.log_path = Path(log_path)
        self.http_port = http_port
        self.tcp_port = tcp_port
        self.host = f"127.0.0.1:{http_port}"
        self.origin = f"http://{self.host}"
        self.timeout = timeout
        self.process = None
        self.token = None
        self.device = None
        self.name = f"Physical CI {label}"

    def start(self):
        require(self.process is None, f"{self.label} is already started")
        
        if os.name == "nt":
            agent_exe = self.install_dir / "lanlink-agent.exe"
        else:
            agent_app = self.install_dir / "LANLink.app" / "Contents" / "MacOS" / "lanlink-agent"
            agent_exe = agent_app
        
        require(agent_exe.is_file(), f"Agent binary not found: {agent_exe}")
        
        argv = [
            str(agent_exe),
            "--data-dir", str(self.data_dir),
            "--http-port", str(self.http_port),
            "--tcp-port", str(self.tcp_port),
            "--name", self.name,
        ]
        
        if os.name != "nt":
            web_dir = self.install_dir / "LANLink.app" / "Contents" / "Resources" / "web"
        else:
            web_dir = self.install_dir / "web"
        
        if web_dir.is_dir():
            argv += ["--web-dir", str(web_dir)]
        
        options = (
            {"creationflags": subprocess.CREATE_NEW_PROCESS_GROUP}
            if os.name == "nt" else {"start_new_session": True}
        )
        
        with self.log_path.open("ab") as log:
            log.write(f"\nStarting {argv!r}\n".encode())
            log.flush()
            self.process = subprocess.Popen(
                argv, stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT,
                env={**os.environ, "RUST_LOG": os.environ.get("LANLINK_TEST_LOG", "lanlink_agent=info")},
                **options,
            )
        
        def healthy():
            try:
                return self.get("/health")
            except (ConnectionRefusedError, ConnectionResetError):
                return None
        
        health = wait_for(f"{self.label} health", healthy, bool, self.timeout)
        require(health.get("service") == "lanlink" and health.get("status") == "ok",
                f"{self.label} returned unexpected health: {health!r}")
        
        session = self.request("GET", "/session", headers={"Sec-Fetch-Site": "same-origin"})
        self.token = session["token"]
        require(isinstance(self.token, str) and self.token, f"{self.label} omitted the session token")
        
        self.device = self.get("/device")
        require(self.device["name"] == self.name and self.device["id"] and self.device["platform"],
                f"{self.label} returned unexpected device identity: {self.device!r}")

    def stop(self):
        process = self.process
        if process is None:
            return
        self.process = None
        self.token = None
        if process.poll() is not None:
            return
        try:
            if os.name == "nt":
                process.terminate()
            else:
                os.killpg(process.pid, signal.SIGTERM)
        except ProcessLookupError:
            pass
        try:
            process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            if os.name == "nt":
                process.kill()
            else:
                try:
                    os.killpg(process.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
            process.wait(timeout=5)

    @property
    def id(self):
        return self.device["id"]

    def request(self, method, path, *, payload=None, body=None, headers=None,
                timeout=HTTP_TIMEOUT, denied=None):
        require(self.process is not None, f"{self.label} has not started")
        require(self.process.poll() is None,
                f"{self.label} exited with {self.process.returncode}. See {self.log_path}")
        
        request_headers = {"Host": self.host}
        if method != "GET":
            request_headers["Origin"] = self.origin
            if self.token:
                request_headers["X-LANLink-Token"] = self.token
        if payload is not None:
            body = json.dumps(payload).encode()
            request_headers["Content-Type"] = "application/json"
        if headers:
            request_headers.update(headers)
        
        connection = http.client.HTTPConnection("127.0.0.1", self.http_port, timeout=timeout)
        try:
            connection.request(method, API + path, body=body, headers=request_headers)
            with connection.getresponse() as response:
                status = response.status
                raw = response.read(READ_LIMIT + 1)
        finally:
            connection.close()
        
        context = f"{self.label} {method} {path} returned HTTP {status}"
        require(len(raw) <= READ_LIMIT, f"{context} with an oversized response")
        
        if denied is not None:
            require(status in denied, f"{context}. Expected rejection. Body: {raw[:500]!r}")
            return status
        
        require(200 <= status < 300, f"{context}. Body: {raw[:500]!r}")
        try:
            return json.loads(raw)
        except ValueError as exc:
            raise TestFailed(f"{context} with invalid JSON: {raw[:500]!r}") from exc

    def get(self, path):
        return self.request("GET", path)

    def change(self, method, path, payload=None, **kwargs):
        response = self.request(method, path, payload=payload, **kwargs)
        require(response.get("ok") is True, f"{self.label} {path} did not report success: {response!r}")

    def peer(self, peer_id):
        devices = self.get("/devices")
        matches = [row for row in devices if row["id"] == peer_id]
        return matches[0] if matches else None

    def connection_addresses(self):
        return self.request("GET", "/connection-addresses",
                          headers={"X-LANLink-Token": self.token})["addresses"]

    def upload(self, peer_id, file_path, timeout):
        boundary = f"lanlink-physical-ci-{os.urandom(16).hex()}"
        head = (
            f"--{boundary}\r\n"
            f'Content-Disposition: form-data; name="file"; filename="{file_path.name}"\r\n'
            "Content-Type: application/octet-stream\r\n\r\n"
        ).encode()
        tail = f"\r\n--{boundary}--\r\n".encode()
        headers = {
            "Content-Type": f"multipart/form-data; boundary={boundary}",
            "Content-Length": str(len(head) + file_path.stat().st_size + len(tail)),
        }
        
        deadline = time.monotonic() + timeout
        with file_path.open("rb") as f:
            def chunks():
                yield head
                while True:
                    require(time.monotonic() < deadline, f"Upload of {file_path.name} timed out")
                    chunk = f.read(MIB)
                    if not chunk:
                        break
                    yield chunk
                yield tail
            
            return self.request("POST", "/transfers?" + urlencode({"peer_id": peer_id}),
                              body=chunks(), headers=headers, timeout=timeout)

    def transfer(self, transfer_id):
        transfers = self.get("/transfers")
        matches = [row for row in transfers if row["id"] == transfer_id]
        return matches[0] if matches else None


def make_test_file(path, size):
    digest = hashlib.sha256()
    with path.open("wb") as f:
        remaining = size
        while remaining > 0:
            chunk = os.urandom(min(remaining, MIB))
            f.write(chunk)
            digest.update(chunk)
            remaining -= len(chunk)
    return digest.hexdigest()


def file_digest(path):
    digest = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(MIB), b""):
            digest.update(chunk)
    return digest.hexdigest()


def reserve_ports(count):
    import socket
    reservations = []
    try:
        for _ in range(count):
            reservation = socket.socket()
            reservations.append(reservation)
            reservation.bind(("127.0.0.1", 0))
        return [reservation.getsockname()[1] for reservation in reservations]
    finally:
        for reservation in reservations:
            reservation.close()


def restore_zip_entry_permissions(info, target):
    """Restore Unix mode bits that ZipFile.extract() ignores."""
    # ZIP create_system 3 is Unix; high 16 bits of external_attr hold st_mode.
    if info.create_system != 3:
        return
    mode = (info.external_attr >> 16) & 0o7777
    if mode == 0:
        return
    path = Path(target)
    if path.exists() and not path.is_symlink():
        os.chmod(path, mode)


def extract_archive(archive_path, extract_dir):
    """Extract ZIP archive and restore Unix permission bits when present."""
    extract_dir = Path(extract_dir)
    extract_dir.mkdir(parents=True, exist_ok=True)
    with zipfile.ZipFile(archive_path, "r") as zf:
        for info in zf.infolist():
            target = zf.extract(info, extract_dir)
            restore_zip_entry_permissions(info, target)


def resolve_install_root(extract_dir):
    """Resolve the package root inside an extracted LANLink archive.

    macOS archives from scripts/macos/package.sh keep a platform-directory
    prefix (macos-*-apple-darwin/LANLink.app/...), matching crates/agent
    upgrade extraction. Windows archives place lanlink-agent.exe at the root.
    """
    extract_dir = Path(extract_dir)
    if (extract_dir / "LANLink.app").is_dir():
        return extract_dir
    if (extract_dir / "lanlink-agent.exe").is_file():
        return extract_dir

    macos_roots = sorted(
        path
        for path in extract_dir.glob("macos-*-apple-darwin")
        if path.is_dir() and (path / "LANLink.app").is_dir()
    )
    if len(macos_roots) == 1:
        return macos_roots[0]
    if len(macos_roots) > 1:
        raise TestFailed(f"Multiple macOS platform directories under {extract_dir}: {macos_roots}")

    windows_roots = sorted(
        path
        for path in extract_dir.glob("windows-*")
        if path.is_dir() and (path / "lanlink-agent.exe").is_file()
    )
    if len(windows_roots) == 1:
        return windows_roots[0]
    if len(windows_roots) > 1:
        raise TestFailed(f"Multiple Windows platform directories under {extract_dir}: {windows_roots}")

    raise TestFailed(f"Could not resolve install root under {extract_dir}")


def ensure_macos_executables(install_root):
    """Ensure macOS agent binaries are executable after ZIP extraction."""
    if os.name == "nt":
        return
    macos_bin = Path(install_root) / "LANLink.app" / "Contents" / "MacOS"
    if not macos_bin.is_dir():
        return
    for name in ("lanlink-agent", "LANLink"):
        binary = macos_bin / name
        if not binary.is_file():
            continue
        mode = binary.stat().st_mode
        if mode & 0o111:
            continue
        binary.chmod(mode | 0o755)


def coordination_dir(rendezvous_dir, run_id):
    """Return the per-run subdirectory used for peer coordination files."""
    require(run_id and "/" not in run_id and "\\" not in run_id and run_id not in {".", ".."},
            f"Invalid run id: {run_id!r}")
    path = Path(rendezvous_dir) / run_id
    path.mkdir(parents=True, exist_ok=True)
    return path


def write_coordination_json(path, payload, run_id):
    data = {**payload, "run_id": run_id}
    with Path(path).open("w", encoding="utf-8") as handle:
        json.dump(data, handle, indent=2)
        handle.write("\n")


def read_coordination_json(path, run_id):
    path = Path(path)
    if not path.exists():
        return None
    try:
        with path.open(encoding="utf-8") as handle:
            data = json.load(handle)
    except (json.JSONDecodeError, OSError):
        return None
    if not isinstance(data, dict) or data.get("run_id") != run_id:
        return None
    return data


def run_role(role, archive, rendezvous_dir, timeout, run_dir, log, run_id):
    """Run one side of the physical acceptance test."""
    log(f"Role: {role}")
    log(f"Platform: {platform.system()} {platform.release()}")
    log(f"Archive: {archive}")
    log(f"Archive SHA-256: {file_digest(archive)}")
    log(f"Rendezvous directory: {rendezvous_dir}")
    log(f"Run id: {run_id}")
    log(f"Run directory: {run_dir}")

    extract_dir = run_dir / "install"
    extract_archive(archive, extract_dir)
    install_dir = resolve_install_root(extract_dir)
    ensure_macos_executables(install_dir)
    log(f"Extracted archive to {extract_dir}; install root {install_dir}")

    shared_dir = coordination_dir(rendezvous_dir, run_id)
    log(f"Coordination directory: {shared_dir}")

    # Start Agent with isolated data directory
    data_dir = run_dir / "data"
    data_dir.mkdir(parents=True, exist_ok=True)
    agent_log = run_dir / "agent.log"
    http_port, tcp_port = reserve_ports(2)

    agent = Agent(role, install_dir, data_dir, agent_log, http_port, tcp_port, timeout)
    
    try:
        agent.start()
        log(f"Started Agent: {agent.device}")
        
        # Write local info to rendezvous
        local_info = {
            "role": role,
            "device_id": agent.id,
            "device_name": agent.name,
            "platform": agent.device["platform"],
            "timestamp": time.time(),
        }
        
        # Get connection addresses
        addresses = agent.connection_addresses()
        require(addresses, f"{role} has no LAN addresses available")
        local_info["address"] = addresses[0]
        log(f"Local connection address: {addresses[0]}")
        
        local_info_path = shared_dir / f"{role}.json"
        write_coordination_json(local_info_path, local_info, run_id)
        log(f"Wrote local info to {local_info_path}")

        # Wait for peer info
        peer_role = "windows" if role == "mac" else "mac"
        peer_info_path = shared_dir / f"{peer_role}.json"

        def read_peer_info():
            return read_coordination_json(peer_info_path, run_id)

        peer_info = wait_for(f"peer {peer_role} info", read_peer_info, bool, timeout)
        log(f"Found peer info: {peer_info}")
        
        # Connect to peer using address
        peer_address = peer_info["address"]
        log(f"Connecting to peer at {peer_address}")
        connect_result = agent.request("POST", "/connections", payload={"address": peer_address})
        peer_id = connect_result["peer_id"]
        require(peer_id == peer_info["device_id"], "Connected to unexpected device")
        log(f"Connected to peer: {peer_id}")
        
        # Initiate pairing (let Mac initiate, Windows responds)
        if role == "mac":
            # Mac initiates pairing
            pairing_result = agent.request("POST", f"/devices/{peer_id}/pair")
            pairing_id = pairing_result["id"]
            log(f"Initiated pairing: {pairing_id}")
            
            # Wait for pairing attempt to appear
            def get_pairing():
                pairings = agent.get("/pairings")
                matches = [p for p in pairings if p["id"] == pairing_id]
                return matches[0] if matches else None
            
            pairing = wait_for("pairing attempt", get_pairing, bool, timeout)
            pairing_code = pairing["code"]
            log(f"Pairing code: {pairing_code}")
            
            # Write pairing code to rendezvous
            pairing_file = shared_dir / "pairing.json"
            write_coordination_json(
                pairing_file, {"code": pairing_code, "id": pairing_id}, run_id
            )
            
            # Confirm pairing
            agent.change("POST", f"/pairings/{pairing_id}/confirm", {"accept": True})
            log("Confirmed pairing on Mac side")
            
            # Wait for bilateral trust
            def is_paired():
                peer = agent.peer(peer_id)
                return peer is not None and peer.get("paired") is True
            
            wait_for("bilateral pairing", is_paired, lambda x: x, timeout)
            log("Bilateral pairing established")
        else:
            # Windows waits for pairing code
            pairing_file = shared_dir / "pairing.json"

            def read_pairing():
                return read_coordination_json(pairing_file, run_id)

            pairing_data = wait_for("pairing code", read_pairing, bool, timeout)
            log(f"Received pairing code: {pairing_data['code']}")
            
            # Wait for pairing attempt to appear in Windows pairings
            def get_windows_pairing():
                pairings = agent.get("/pairings")
                matches = [p for p in pairings if p["peer_id"] == peer_id]
                return matches[0] if matches else None
            
            windows_pairing = wait_for("Windows pairing attempt", get_windows_pairing, bool, timeout)
            require(windows_pairing["code"] == pairing_data["code"], "Pairing codes do not match")
            log(f"Pairing codes match: {windows_pairing['code']}")
            
            # Confirm pairing
            agent.change("POST", f"/pairings/{windows_pairing['id']}/confirm", {"accept": True})
            log("Confirmed pairing on Windows side")
            
            # Wait for bilateral trust
            def is_paired():
                peer = agent.peer(peer_id)
                return peer is not None and peer.get("paired") is True
            
            wait_for("bilateral pairing", is_paired, lambda x: x, timeout)
            log("Bilateral pairing established")
        
        # Exchange messages
        outgoing_body = f"测试消息来自 {role}"
        log(f"Sending message: {outgoing_body}")
        message_result = agent.request("POST", "/messages", payload={"peer_id": peer_id, "body": outgoing_body})
        message_id = message_result["id"]
        
        def message_sent():
            messages = agent.request("GET", f"/messages?peer_id={peer_id}")
            matches = [m for m in messages if m["id"] == message_id]
            if not matches:
                return False
            return matches[0]["status"] == "sent"
        
        wait_for(f"message {message_id} sent", message_sent, lambda x: x, timeout)
        log(f"Message sent successfully: {message_id}")
        
        # Wait for incoming message
        def received_message():
            messages = agent.request("GET", f"/messages?peer_id={peer_id}")
            incoming = [m for m in messages if m["direction"] == "incoming"]
            return incoming[0] if incoming else None
        
        incoming_msg = wait_for("incoming message", received_message, bool, timeout)
        log(f"Received message: {incoming_msg['body']}")
        
        # Create test file
        test_file = run_dir / "test-file.bin"
        file_size = 1 * MIB
        expected_digest = make_test_file(test_file, file_size)
        log(f"Created test file: {test_file.name}, {file_size} bytes, SHA-256: {expected_digest}")
        
        # Upload file (Mac sends, Windows receives)
        if role == "mac":
            transfer = agent.upload(peer_id, test_file, timeout)
            transfer_id = transfer["id"]
            log(f"Uploaded file, transfer ID: {transfer_id}")
            
            # Write transfer info to rendezvous
            transfer_file = shared_dir / "transfer.json"
            write_coordination_json(
                transfer_file, {"id": transfer_id, "sha256": expected_digest}, run_id
            )
            
            # Wait for completion
            def transfer_completed():
                t = agent.transfer(transfer_id)
                if t is None:
                    return False
                require(t["status"] not in ["failed", "rejected", "cancelled"],
                       f"Transfer failed: {t}")
                return t["status"] == "completed"
            
            wait_for("transfer completion", transfer_completed, lambda x: x, timeout)
            log(f"Transfer {transfer_id} completed")
        else:
            # Windows receives
            transfer_file = shared_dir / "transfer.json"

            def read_transfer():
                return read_coordination_json(transfer_file, run_id)

            transfer_info = wait_for("transfer info", read_transfer, bool, timeout)
            transfer_id = transfer_info["id"]
            expected_sha = transfer_info["sha256"]
            log(f"Receiving transfer: {transfer_id}")
            
            # Wait for transfer offer
            def transfer_offered():
                t = agent.transfer(transfer_id)
                return t is not None and t["status"] == "offered"
            
            wait_for("transfer offer", transfer_offered, lambda x: x, timeout)
            log(f"Transfer {transfer_id} offered")
            
            # Accept transfer
            agent.change("POST", f"/transfers/{transfer_id}/accept")
            log(f"Accepted transfer {transfer_id}")
            
            # Wait for completion
            def transfer_completed():
                t = agent.transfer(transfer_id)
                if t is None:
                    return False
                require(t["status"] not in ["failed", "rejected", "cancelled"],
                       f"Transfer failed: {t}")
                return t["status"] == "completed"
            
            wait_for("transfer completion", transfer_completed, lambda x: x, timeout)
            received_transfer = agent.transfer(transfer_id)
            log(f"Transfer {transfer_id} completed")
            
            # Verify SHA-256
            require(received_transfer["sha256"] == expected_sha,
                   f"SHA-256 mismatch: expected {expected_sha}, got {received_transfer['sha256']}")
            log(f"SHA-256 verified: {expected_sha}")
            
            # Verify downloaded file
            settings = agent.get("/settings")
            download_dir = Path(settings["download_dir"])
            received_files = list(download_dir.glob(f"{transfer_id}-*"))
            require(len(received_files) == 1, f"Expected 1 received file, found {len(received_files)}")
            received_file = received_files[0]
            disk_digest = file_digest(received_file)
            require(disk_digest == expected_sha,
                   f"Disk file SHA-256 mismatch: expected {expected_sha}, got {disk_digest}")
            log(f"Received file verified on disk: {received_file.name}")
        
        # Reverse transfer (Windows sends, Mac receives)
        if role == "windows":
            reverse_file = run_dir / "reverse-file.bin"
            reverse_digest = make_test_file(reverse_file, file_size)
            log(f"Created reverse test file: {reverse_file.name}, SHA-256: {reverse_digest}")
            
            transfer = agent.upload(peer_id, reverse_file, timeout)
            transfer_id = transfer["id"]
            log(f"Uploaded reverse file, transfer ID: {transfer_id}")
            
            # Write reverse transfer info
            reverse_transfer_file = shared_dir / "reverse-transfer.json"
            write_coordination_json(
                reverse_transfer_file, {"id": transfer_id, "sha256": reverse_digest}, run_id
            )
            
            # Wait for completion
            def transfer_completed():
                t = agent.transfer(transfer_id)
                if t is None:
                    return False
                require(t["status"] not in ["failed", "rejected", "cancelled"],
                       f"Reverse transfer failed: {t}")
                return t["status"] == "completed"
            
            wait_for("reverse transfer completion", transfer_completed, lambda x: x, timeout)
            log(f"Reverse transfer {transfer_id} completed")
        else:
            # Mac receives reverse transfer
            reverse_transfer_file = shared_dir / "reverse-transfer.json"

            def read_reverse_transfer():
                return read_coordination_json(reverse_transfer_file, run_id)

            reverse_info = wait_for("reverse transfer info", read_reverse_transfer, bool, timeout)
            transfer_id = reverse_info["id"]
            expected_sha = reverse_info["sha256"]
            log(f"Receiving reverse transfer: {transfer_id}")
            
            # Wait for transfer offer
            def transfer_offered():
                t = agent.transfer(transfer_id)
                return t is not None and t["status"] == "offered"
            
            wait_for("reverse transfer offer", transfer_offered, lambda x: x, timeout)
            log(f"Reverse transfer {transfer_id} offered")
            
            # Accept transfer
            agent.change("POST", f"/transfers/{transfer_id}/accept")
            log(f"Accepted reverse transfer {transfer_id}")
            
            # Wait for completion
            def transfer_completed():
                t = agent.transfer(transfer_id)
                if t is None:
                    return False
                require(t["status"] not in ["failed", "rejected", "cancelled"],
                       f"Reverse transfer failed: {t}")
                return t["status"] == "completed"
            
            wait_for("reverse transfer completion", transfer_completed, lambda x: x, timeout)
            received_transfer = agent.transfer(transfer_id)
            log(f"Reverse transfer {transfer_id} completed")
            
            # Verify SHA-256
            require(received_transfer["sha256"] == expected_sha,
                   f"Reverse SHA-256 mismatch: expected {expected_sha}, got {received_transfer['sha256']}")
            log(f"Reverse SHA-256 verified: {expected_sha}")
            
            # Verify downloaded file
            settings = agent.get("/settings")
            download_dir = Path(settings["download_dir"])
            received_files = list(download_dir.glob(f"{transfer_id}-*"))
            require(len(received_files) == 1, f"Expected 1 reverse received file, found {len(received_files)}")
            received_file = received_files[0]
            disk_digest = file_digest(received_file)
            require(disk_digest == expected_sha,
                   f"Reverse disk file SHA-256 mismatch: expected {expected_sha}, got {disk_digest}")
            log(f"Reverse received file verified on disk: {received_file.name}")
        
        log(f"PASS {role} completed all checks")
    finally:
        agent.stop()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--role", required=True, choices=["mac", "windows"],
                       help="Role of this runner (mac or windows)")
    parser.add_argument("--archive", required=True, type=Path,
                       help="Path to the built LANLink archive (ZIP)")
    parser.add_argument("--rendezvous-dir", required=True, type=Path,
                       help="Shared directory for coordination between runners")
    parser.add_argument(
        "--run-id",
        required=True,
        help="Workflow run identifier used to isolate coordination files "
             "(e.g. ${{ github.run_id }}-${{ github.run_attempt }})",
    )
    parser.add_argument("--timeout", type=float, default=180,
                       help="Timeout in seconds for waiting operations")
    args = parser.parse_args()

    require(args.archive.is_file(), f"Archive not found: {args.archive}")
    args.rendezvous_dir.mkdir(parents=True, exist_ok=True)
    coordination_dir(args.rendezvous_dir, args.run_id)

    run_dir = Path(tempfile.mkdtemp(prefix=f"lanlink-physical-{args.role}-"))
    summary_log = run_dir / "summary.log"

    def log(line):
        print(line, flush=True)
        with summary_log.open("a", encoding="utf-8") as f:
            print(line, file=f, flush=True)

    log("Physical acceptance test starting")
    log(f"Run directory: {run_dir}")

    try:
        run_role(
            args.role,
            args.archive,
            args.rendezvous_dir,
            args.timeout,
            run_dir,
            log,
            args.run_id,
        )
        log("PASS physical dual-machine acceptance test completed")
        return 0
    except (Exception, KeyboardInterrupt) as exc:
        log(f"FAIL {exc}")
        import traceback
        with summary_log.open("a") as f:
            traceback.print_exc(file=f)
        return 1


if __name__ == "__main__":
    sys.exit(main())
