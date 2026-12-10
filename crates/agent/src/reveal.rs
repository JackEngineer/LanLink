use crate::{files, state::State};
use lanlink_protocol::{Direction, TransferStatus};
use std::{io, path::PathBuf};
use uuid::Uuid;

#[derive(Debug, PartialEq, Eq)]
pub enum RevealError {
    MissingTransfer,
    NotReceived,
    MissingFile,
    UnsafePath,
    #[cfg(not(any(target_os = "macos", windows)))]
    Unsupported,
    Failed,
}

fn file_error(error: io::Error) -> RevealError {
    tracing::debug!(?error, "Could not resolve received file");
    if error.kind() == io::ErrorKind::NotFound {
        RevealError::MissingFile
    } else {
        RevealError::Failed
    }
}

async fn received_path(state: &State, id: &str) -> Result<PathBuf, RevealError> {
    if Uuid::parse_str(id).is_err()
        || !state
            .store
            .transfer_exists(id)
            .await
            .map_err(|_| RevealError::Failed)?
    {
        return Err(RevealError::MissingTransfer);
    }
    let transfer = state
        .store
        .transfer(id)
        .await
        .map_err(|_| RevealError::Failed)?;
    if transfer.direction != Direction::Incoming || transfer.status != TransferStatus::Completed {
        return Err(RevealError::NotReceived);
    }
    let path = files::download_path(state, &transfer)
        .await
        .map_err(file_error)?;
    let directory = PathBuf::from(&state.settings.read().await.download_dir);
    if path.parent() != Some(directory.as_path()) {
        return Err(RevealError::UnsafePath);
    }
    let metadata = tokio::fs::symlink_metadata(&path)
        .await
        .map_err(file_error)?;
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return Err(RevealError::UnsafePath);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(RevealError::UnsafePath);
        }
    }
    let directory = tokio::fs::canonicalize(directory)
        .await
        .map_err(file_error)?;
    let path = tokio::fs::canonicalize(path).await.map_err(file_error)?;
    if path.parent() != Some(directory.as_path()) {
        return Err(RevealError::UnsafePath);
    }
    Ok(path)
}

pub async fn reveal(state: &State, id: &str) -> Result<(), RevealError> {
    let path = received_path(state, id).await?;
    #[cfg(any(target_os = "macos", windows))]
    {
        tokio::task::spawn_blocking(move || show_in_folder(&path))
            .await
            .map_err(|_| RevealError::Failed)?
            .map_err(|error| {
                tracing::warn!(?error, "Could not reveal received file");
                RevealError::Failed
            })
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = path;
        Err(RevealError::Unsupported)
    }
}

#[cfg(target_os = "macos")]
fn show_in_folder(path: &std::path::Path) -> io::Result<()> {
    let status = std::process::Command::new("/usr/bin/open")
        .arg("-R")
        .arg(path)
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other("Finder reveal failed"))
    }
}

#[cfg(windows)]
fn show_in_folder(path: &std::path::Path) -> io::Result<()> {
    // A fresh thread owns its COM apartment; Tokio's blocking pool may already use another model.
    let path = path.to_owned();
    std::thread::spawn(move || windows::show(&path))
        .join()
        .map_err(|_| io::Error::other("Explorer reveal thread failed"))?
}

#[cfg(windows)]
mod windows {
    use std::{ffi::c_void, io, os::windows::ffi::OsStrExt, path::Path, ptr};

    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoInitializeEx(reserved: *mut c_void, model: u32) -> i32;
        fn CoUninitialize();
        fn CoTaskMemFree(memory: *mut c_void);
    }
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn SHParseDisplayName(
            name: *const u16,
            binding: *mut c_void,
            pidl: *mut *mut c_void,
            attributes: u32,
            found: *mut u32,
        ) -> i32;
        fn SHOpenFolderAndSelectItems(
            folder: *const c_void,
            count: u32,
            children: *const *const c_void,
            flags: u32,
        ) -> i32;
    }

    fn check(result: i32) -> io::Result<()> {
        if result < 0 {
            Err(io::Error::other(format!("Shell HRESULT {result:#x}")))
        } else {
            Ok(())
        }
    }

    pub(super) fn show(path: &Path) -> io::Result<()> {
        const COINIT_APARTMENTTHREADED: u32 = 2;
        let path = shell_path(path);
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        // The input is an absolute filesystem path. count=0 selects this item in its parent.
        unsafe {
            check(CoInitializeEx(ptr::null_mut(), COINIT_APARTMENTTHREADED))?;
            let mut pidl = ptr::null_mut();
            let parsed = SHParseDisplayName(
                wide.as_ptr(),
                ptr::null_mut(),
                &mut pidl,
                0,
                ptr::null_mut(),
            );
            let result = check(parsed).and_then(|()| {
                if pidl.is_null() {
                    return Err(io::Error::other("Shell returned no item"));
                }
                check(SHOpenFolderAndSelectItems(pidl, 0, ptr::null(), 0))
            });
            CoTaskMemFree(pidl);
            CoUninitialize();
            result
        }
    }

    fn shell_path(path: &Path) -> std::path::PathBuf {
        use std::path::{Component, Prefix};
        let mut components = path.components();
        match components.next() {
            Some(Component::Prefix(prefix)) => match prefix.kind() {
                Prefix::VerbatimDisk(drive) => {
                    let mut result = std::path::PathBuf::from(format!("{}:\\", drive as char));
                    result.extend(components);
                    result
                }
                Prefix::VerbatimUNC(server, share) => {
                    let mut result = std::path::PathBuf::from(r"\\");
                    result.push(server);
                    result.push(share);
                    result.extend(components);
                    result
                }
                _ => path.to_owned(),
            },
            _ => path.to_owned(),
        }
    }

    #[test]
    fn shell_paths_preserve_unicode_spaces_and_commas() {
        assert_eq!(
            shell_path(Path::new(r"\\?\C:\接收 文件\a,b.txt")),
            Path::new(r"C:\接收 文件\a,b.txt")
        );
        assert_eq!(
            shell_path(Path::new(r"\\?\UNC\server\share\接收 文件\a,b.txt")),
            Path::new(r"\\server\share\接收 文件\a,b.txt")
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{http, state, upgrade};
    use axum::{
        body::{Body, to_bytes},
        http::{Request, StatusCode, header},
    };
    use std::sync::Arc;
    use tower::ServiceExt;

    fn transfer(name: &str) -> lanlink_protocol::Transfer {
        lanlink_protocol::Transfer {
            id: Uuid::new_v4().to_string(),
            peer_id: "a".repeat(64),
            direction: Direction::Incoming,
            name: name.into(),
            size: 3,
            sha256: "a".repeat(64),
            offset: 3,
            status: TransferStatus::Completed,
            failure_kind: None,
            error: None,
            created_at: 1,
        }
    }

    fn router(app: &Arc<state::State>) -> axum::Router {
        http::router(
            app.clone(),
            app.root.clone(),
            upgrade::Updater::new(&app.root, &app.root, 0),
        )
    }

    fn request(app: &state::State, id: &str) -> Request<Body> {
        Request::builder()
            .method("POST")
            .uri(format!("/api/v1/transfers/{id}/reveal"))
            .header(header::HOST, &app.host)
            .header(header::ORIGIN, &app.origin)
            .header("x-lanlink-token", &app.token)
            .body(Body::empty())
            .unwrap()
    }

    async fn assert_error(
        response: axum::response::Response,
        status: StatusCode,
        message: &str,
    ) -> anyhow::Result<()> {
        assert_eq!(response.status(), status);
        let body = to_bytes(response.into_body(), 1024).await?;
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&body)?["error"],
            message
        );
        Ok(())
    }

    #[tokio::test]
    async fn reveal_requires_local_host_origin_and_token() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let app = Arc::new(state::test_state(root.path()).await?);
        for name in [
            header::HOST,
            header::ORIGIN,
            axum::http::HeaderName::from_static("x-lanlink-token"),
        ] {
            let mut req = request(&app, "missing");
            req.headers_mut().remove(name.clone());
            assert_error(
                router(&app).oneshot(req).await?,
                StatusCode::FORBIDDEN,
                "本机来源或身份验证未通过。",
            )
            .await?;
            let mut req = request(&app, "missing");
            req.headers_mut()
                .insert(name, axum::http::HeaderValue::from_static("invalid"));
            assert_error(
                router(&app).oneshot(req).await?,
                StatusCode::FORBIDDEN,
                "本机来源或身份验证未通过。",
            )
            .await?;
        }
        Ok(())
    }

    #[tokio::test]
    async fn reveal_rejects_every_unfinished_status_and_outgoing_transfer() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let app = Arc::new(state::test_state(root.path()).await?);
        for direction in [Direction::Incoming, Direction::Outgoing] {
            for status in [
                TransferStatus::Offered,
                TransferStatus::AwaitingAccept,
                TransferStatus::Transferring,
                TransferStatus::Paused,
                TransferStatus::Completed,
                TransferStatus::Rejected,
                TransferStatus::Cancelled,
                TransferStatus::Failed,
            ] {
                if direction == Direction::Incoming && status == TransferStatus::Completed {
                    continue;
                }
                let mut t = transfer("report.txt");
                t.direction = direction;
                t.status = status;
                app.store.insert_transfer(&t).await?;
                assert_error(
                    router(&app).oneshot(request(&app, &t.id)).await?,
                    StatusCode::CONFLICT,
                    "只能定位已接收完成的文件。",
                )
                .await?;
                assert_eq!(app.store.transfer(&t.id).await?, t);
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn resolves_current_and_historical_names_and_duplicate_names_after_restart()
    -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let mut history = Vec::new();
        {
            let app = state::test_state(root.path()).await?;
            for (name, saved) in [
                ("同名 文件,a.txt", "同名 文件,a.txt"),
                ("同名 文件,a.txt", "同名 文件,a.txt"),
                (". .report.txt", ".report.txt"),
                (". .new.txt", "new.txt"),
                #[cfg(unix)]
                ("report. .", "report."),
            ] {
                let t = transfer(name);
                let path = root
                    .path()
                    .join("downloads")
                    .join(format!("{}-{saved}", t.id));
                tokio::fs::write(&path, t.id.as_bytes()).await?;
                app.store.insert_transfer(&t).await?;
                history.push((t, path));
            }
        }
        let app = state::test_state(root.path()).await?;
        for (t, expected) in &history {
            let resolved = received_path(&app, &t.id).await.unwrap();
            assert_eq!(resolved, tokio::fs::canonicalize(expected).await?);
            assert_eq!(tokio::fs::read(resolved).await?, t.id.as_bytes());
            assert_eq!(app.store.transfer(&t.id).await?, *t);
        }
        assert_ne!(history[0].1, history[1].1);
        Ok(())
    }

    #[tokio::test]
    async fn reveal_reports_moved_or_deleted_file_without_mutating_history() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let app = Arc::new(state::test_state(root.path()).await?);
        let t = transfer("file.txt");
        app.store.insert_transfer(&t).await?;
        let path = files::download_path(&app, &t).await?;
        tokio::fs::write(&path, b"abc").await?;
        tokio::fs::rename(&path, root.path().join("moved.txt")).await?;
        assert_error(
            router(&app).oneshot(request(&app, &t.id)).await?,
            StatusCode::NOT_FOUND,
            "找不到文件，文件可能已被移动或删除。",
        )
        .await?;
        tokio::fs::write(&path, b"abc").await?;
        tokio::fs::remove_file(&path).await?;
        assert_error(
            router(&app).oneshot(request(&app, &t.id)).await?,
            StatusCode::NOT_FOUND,
            "找不到文件，文件可能已被移动或删除。",
        )
        .await?;
        assert_eq!(app.store.transfer(&t.id).await?, t);
        Ok(())
    }

    #[tokio::test]
    async fn reveal_rejects_a_directory_in_place_of_the_file() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let app = Arc::new(state::test_state(root.path()).await?);
        let t = transfer("directory.txt");
        app.store.insert_transfer(&t).await?;
        tokio::fs::create_dir(files::download_path(&app, &t).await?).await?;
        assert_error(
            router(&app).oneshot(request(&app, &t.id)).await?,
            StatusCode::FORBIDDEN,
            "无法定位文件，接收目录中的文件位置已改变。",
        )
        .await?;
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn reveal_rejects_symlinks_including_legacy_paths() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let app = Arc::new(state::test_state(root.path()).await?);
        let outside = root.path().join("outside.txt");
        tokio::fs::write(&outside, b"abc").await?;
        for (name, saved) in [("file.txt", "file.txt"), (". .legacy.txt", ".legacy.txt")] {
            let t = transfer(name);
            app.store.insert_transfer(&t).await?;
            let path = root
                .path()
                .join("downloads")
                .join(format!("{}-{saved}", t.id));
            std::os::unix::fs::symlink(&outside, &path)?;
            assert_error(
                router(&app).oneshot(request(&app, &t.id)).await?,
                StatusCode::FORBIDDEN,
                "无法定位文件，接收目录中的文件位置已改变。",
            )
            .await?;
            assert_eq!(tokio::fs::read(&outside).await?, b"abc");
        }
        Ok(())
    }

    #[tokio::test]
    async fn reveal_does_not_accept_client_paths_or_get_requests() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let app = Arc::new(state::test_state(root.path()).await?);
        let t = transfer("file.txt");
        app.store.insert_transfer(&t).await?;
        let mut req = request(&app, &t.id);
        *req.uri_mut() = format!("/api/v1/transfers/{}/reveal?path=/etc/passwd", t.id).parse()?;
        *req.body_mut() = Body::from(r#"{"path":"/etc/passwd"}"#);
        assert_error(
            router(&app).oneshot(req).await?,
            StatusCode::NOT_FOUND,
            "找不到文件，文件可能已被移动或删除。",
        )
        .await?;
        let mut req = request(&app, &t.id);
        *req.method_mut() = axum::http::Method::GET;
        assert_eq!(
            router(&app).oneshot(req).await?.status(),
            StatusCode::METHOD_NOT_ALLOWED
        );
        Ok(())
    }

    #[cfg(not(any(target_os = "macos", windows)))]
    #[tokio::test]
    async fn reveal_reports_unsupported_platform() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let app = Arc::new(state::test_state(root.path()).await?);
        let t = transfer("file.txt");
        app.store.insert_transfer(&t).await?;
        tokio::fs::write(files::download_path(&app, &t).await?, b"abc").await?;
        assert_error(
            router(&app).oneshot(request(&app, &t.id)).await?,
            StatusCode::NOT_IMPLEMENTED,
            "当前系统不支持在文件夹中显示。",
        )
        .await?;
        Ok(())
    }

    #[cfg(any(target_os = "macos", windows))]
    #[tokio::test]
    #[ignore = "需要桌面会话，会在系统文件管理器中选中文件"]
    async fn native_reveal_returns_204_without_a_body() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let app = Arc::new(state::test_state(root.path()).await?);
        let t = transfer("接收 文件,a.txt");
        app.store.insert_transfer(&t).await?;
        let path = files::download_path(&app, &t).await?;
        tokio::fs::write(&path, b"abc").await?;
        let response = router(&app).oneshot(request(&app, &t.id)).await?;
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        assert!(!response.headers().contains_key(header::CONTENT_TYPE));
        assert!(to_bytes(response.into_body(), 1024).await?.is_empty());
        assert_eq!(tokio::fs::read(&path).await?, b"abc");
        assert_eq!(app.store.transfer(&t.id).await?, t);
        if std::env::var_os("LANLINK_REVEAL_KEEP_FIXTURE").is_some() {
            eprintln!("定位验收文件：{}", path.display());
            let _ = root.keep();
        }
        Ok(())
    }

    #[tokio::test]
    async fn reveal_route_reports_missing_transfer_in_chinese() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let app = Arc::new(state::test_state(root.path()).await?);
        let unknown = Uuid::new_v4().to_string();
        for id in ["missing", &unknown] {
            assert_error(
                router(&app).oneshot(request(&app, id)).await?,
                StatusCode::NOT_FOUND,
                "找不到这条传输记录。",
            )
            .await?;
        }
        Ok(())
    }
}
