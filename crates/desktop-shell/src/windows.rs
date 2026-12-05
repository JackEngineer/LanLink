use std::{
    error::Error,
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::PathBuf,
    ptr,
    time::{Duration, Instant},
};

use tao::{
    dpi::LogicalSize,
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoop},
    platform::{
        run_return::EventLoopExtRunReturn,
        windows::{IconExtWindows, WindowBuilderExtWindows},
    },
    window::{Icon, WindowBuilder},
};
use windows_sys::Win32::{
    Foundation::{WAIT_ABANDONED, WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::Threading::{CreateMutexW, WaitForSingleObject},
    UI::WindowsAndMessaging::{
        FindWindowW, IsIconic, MB_ICONERROR, MB_OK, MessageBoxW, SW_RESTORE, SetForegroundWindow,
        ShowWindowAsync,
    },
};
use wry::{NewWindowResponse, WebContext, WebViewBuilder};

use super::{WORKBENCH_URL, same_origin, window_dimensions};

const WINDOW_CLASS: &str = "LANLink.Desktop.Workbench";

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

// Hold the mutex on the UI thread for the window's lifetime. A second launch can
// also take over if the owner exits before publishing its HWND.
fn acquire_or_activate() -> io::Result<Option<OwnedHandle>> {
    let mutex = unsafe {
        CreateMutexW(
            ptr::null(),
            0,
            wide(r"Local\LANLink.Desktop.Workbench").as_ptr(),
        )
    };
    if mutex.is_null() {
        return Err(io::Error::last_os_error());
    }
    let mutex = unsafe { OwnedHandle::from_raw_handle(mutex) };
    let class = wide(WINDOW_CLASS);
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        match unsafe { WaitForSingleObject(mutex.as_raw_handle(), 50) } {
            WAIT_OBJECT_0 | WAIT_ABANDONED => return Ok(Some(mutex)),
            WAIT_TIMEOUT => {}
            _ => return Err(io::Error::last_os_error()),
        }
        let hwnd = unsafe { FindWindowW(class.as_ptr(), ptr::null()) };
        if !hwnd.is_null() {
            unsafe {
                if IsIconic(hwnd) != 0 {
                    ShowWindowAsync(hwnd, SW_RESTORE);
                }
                SetForegroundWindow(hwnd);
            }
            return Ok(None);
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "LANLink 窗口仍在启动，请稍后重试。",
            ));
        }
    }
}

pub fn run() -> Result<(), Box<dyn Error>> {
    let Some(_instance) = acquire_or_activate()? else {
        return Ok(());
    };
    let local = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or("Local application data directory is unavailable")?;
    let profile = local.join(r"LANLink\LANLink\WebView2");
    std::fs::create_dir_all(&profile)?;
    let mut events = EventLoop::new();
    let visible = events.primary_monitor().map(|monitor| {
        let size = monitor.size().to_logical::<f64>(monitor.scale_factor());
        (size.width, size.height)
    });
    let (initial, minimum) = window_dimensions(visible.unwrap_or((960.0, 720.0)));
    // Resource 1 is the same .ico embedded into the installer and the Agent.
    let icon = Icon::from_resource(1, None).ok();
    let window = WindowBuilder::new()
        .with_title("LANLink")
        .with_window_classname(WINDOW_CLASS)
        .with_window_icon(icon.clone())
        .with_taskbar_icon(icon)
        .with_inner_size(LogicalSize::new(initial.0, initial.1))
        .with_min_inner_size(LogicalSize::new(minimum.0, minimum.1))
        // Let WebView2 deliver Explorer drops to the existing HTML file input.
        .with_drag_and_drop(false)
        .with_visible(false)
        .build(&events)?;
    let mut context = WebContext::new(Some(profile));
    let _web = WebViewBuilder::new_with_web_context(&mut context)
        .with_url(WORKBENCH_URL)
        .with_navigation_handler(|url| same_origin(&url))
        .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
        .with_download_started_handler(|url, _| same_origin(&url))
        .with_general_autofill_enabled(false)
        .with_devtools(false)
        .build(&window)?;
    window.set_visible(true);
    window.set_focus();
    // Return through this scope so the WebView2 controller closes before its parent HWND.
    events.run_return(|event, _, flow| {
        *flow = ControlFlow::Wait;
        if matches!(
            event,
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            }
        ) {
            *flow = ControlFlow::Exit;
        }
    });
    Ok(())
}

pub fn show_startup_error(error: &(dyn Error + 'static)) {
    eprintln!("LANLink desktop window: {error}");
    let message = if error.is::<wry::Error>() {
        "无法打开 LANLink 窗口。请确认已安装 Microsoft Edge WebView2 运行时，再从开始菜单重试。"
    } else {
        "无法打开 LANLink 窗口。请稍后从开始菜单重试。"
    };
    unsafe {
        MessageBoxW(
            ptr::null_mut(),
            wide(message).as_ptr(),
            wide("LANLink").as_ptr(),
            MB_OK | MB_ICONERROR,
        )
    };
}
