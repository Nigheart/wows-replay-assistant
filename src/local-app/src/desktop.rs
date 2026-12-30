use anyhow::{Result, bail, ensure};
use std::os::windows::io::{FromRawHandle, OwnedHandle};
use std::{
    ffi::OsStr,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    sync::OnceLock,
};
use windows_sys::Win32::{
    Foundation::*,
    System::{Com::*, LibraryLoader::GetModuleHandleW},
    UI::{Shell::*, WindowsAndMessaging::*},
};
pub fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain(Some(0)).collect()
}
static URL: OnceLock<String> = OnceLock::new();
static RESTART: OnceLock<u32> = OnceLock::new();
const CLICK: u32 = WM_APP + 1;
const POPUP: u32 = WM_APP + 3;
const OPEN: u32 = WM_APP + 2;
fn title(root: &Path) -> Vec<u16> {
    wide(format!("WBR Local {}", root.display()))
}
pub fn error(message: &str) {
    unsafe {
        MessageBoxW(
            null_mut(),
            wide(message).as_ptr(),
            wide(env!("WBR_NAME")).as_ptr(),
            MB_ICONERROR,
        );
    }
}
// 名称不含安装路径或版本，句柄随进程退出自动释放。
fn session_guard(name: &str) -> Result<Option<OwnedHandle>> {
    let name = wide(name);
    unsafe {
        let raw = windows_sys::Win32::System::Threading::CreateMutexW(null(), 0, name.as_ptr());
        if raw.is_null() {
            return Err(std::io::Error::last_os_error().into());
        }
        let exists = GetLastError() == ERROR_ALREADY_EXISTS;
        let handle = OwnedHandle::from_raw_handle(raw);
        Ok((!exists).then_some(handle))
    }
}
pub fn single_instance(silent: bool) -> Result<Option<OwnedHandle>> {
    let guard = session_guard(r"Local\WbrLocal.ReplayLibrary.SingleInstance")?;
    // D18 及之前只锁数据目录，启动新版时也需要识别已有的隐藏托盘窗口。
    let existing = unsafe { FindWindowW(wide("WbrLocalTray").as_ptr(), null()) };
    if guard.is_none() || !existing.is_null() {
        if !silent {
            activate(None)?
        }
        return Ok(None);
    }
    Ok(guard)
}
pub fn activate(root: Option<&Path>) -> Result<()> {
    let title = root.map(title);
    for _ in 0..60 {
        let hwnd = unsafe {
            FindWindowW(
                wide("WbrLocalTray").as_ptr(),
                title.as_ref().map_or(null(), |s| s.as_ptr()),
            )
        };
        if !hwnd.is_null() && unsafe { PostMessageW(hwnd, OPEN, 0, 0) } != 0 {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(100))
    }
    bail!("应用正在启动或退出，请稍后重试")
}
fn browser(settings: bool) {
    navigate(if settings { "#settings" } else { "" })
}
pub fn navigate(fragment: &str) {
    let url = format!("{}{}", URL.get().unwrap(), fragment);
    let opened = unsafe {
        ShellExecuteW(
            null_mut(),
            wide("open").as_ptr(),
            wide(&url).as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        )
    } as isize;
    if opened <= 32 {
        error(&format!("请在浏览器中打开 {url}"))
    }
}
pub fn select_zip() -> Result<Option<PathBuf>> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::UI::Controls::Dialogs::*;
    let filter = wide("程序更新包 (*.zip)\0*.zip\0");
    let title = wide("选择可信来源的 WBR-Local-D版本号.zip");
    let mut buf = vec![0u16; 32768];
    let mut dialog = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        lpstrFilter: filter.as_ptr(),
        lpstrTitle: title.as_ptr(),
        lpstrFile: buf.as_mut_ptr(),
        nMaxFile: buf.len() as u32,
        Flags: OFN_FILEMUSTEXIST | OFN_NOCHANGEDIR | OFN_PATHMUSTEXIST | OFN_DONTADDTORECENT,
        ..Default::default()
    };
    if unsafe { GetOpenFileNameW(&mut dialog) } == 0 {
        ensure!(
            unsafe { CommDlgExtendedError() } == 0,
            "打开更新包选择窗口失败"
        );
        return Ok(None);
    }
    let len = buf.iter().position(|v| *v == 0).unwrap_or(buf.len());
    Ok(Some(std::ffi::OsString::from_wide(&buf[..len]).into()))
}
pub fn select_dir(title: &str) -> Result<Option<PathBuf>> {
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
    use windows::Win32::UI::Shell::{
        FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS,
        FileOpenDialog, IFileOpenDialog, SIGDN_FILESYSPATH,
    };
    use windows::core::{HRESULT, HSTRING};

    // 在同一线程销毁对话框及结果，再释放这次 STA 初始化。
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe { CoUninitialize() }
        }
    }
    unsafe {
        ensure!(
            CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32) >= 0,
            "无法启动目录选择器"
        );
        let _sta = Apartment;
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetOptions(
            dialog.GetOptions()? | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM
                | FOS_PATHMUSTEXIST | FOS_NOCHANGEDIR,
        )?;
        dialog.SetTitle(&HSTRING::from(title))?;
        if let Err(err) = dialog.Show(None) {
            if err.code() == HRESULT::from_win32(ERROR_CANCELLED) {
                return Ok(None);
            }
            return Err(err.into());
        }
        let item = dialog.GetResult()?;
        let raw = item.GetDisplayName(SIGDN_FILESYSPATH)?;
        use std::os::windows::ffi::OsStringExt;
        let path = std::ffi::OsString::from_wide(raw.as_wide());
        CoTaskMemFree(raw.0.cast());
        Ok(Some(crate::library::normal(Path::new(&path))?))
    }
}

// 在小尺寸托盘上绘制青色锚形标记。Windows 复制图标后释放句柄。
fn notify(hwnd: HWND, op: u32) -> bool {
    unsafe {
        let icon = LoadIconW(
            GetModuleHandleW(null()),
            std::ptr::without_provenance::<u16>(1),
        );
        let mut info = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: CLICK,
            hIcon: if icon.is_null() {
                LoadIconW(null_mut(), IDI_APPLICATION)
            } else {
                icon
            },
            ..std::mem::zeroed()
        };
        let label = wide(format!(
            "{} D{} | 本地服务运行中",
            env!("WBR_NAME"),
            crate::upgrade::VERSION
        ));
        info.szTip[..label.len()].copy_from_slice(&label);
        Shell_NotifyIconW(op, &info) != 0
    }
}
unsafe extern "system" fn window(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            OPEN => browser(false),
            POPUP => crate::popup::show(hwnd),
            CLICK if l as u32 == WM_LBUTTONDBLCLK => browser(false),
            CLICK if l as u32 == WM_RBUTTONUP => {
                let menu = CreatePopupMenu();
                if menu.is_null() {
                    return 0;
                }
                for (id, label) in [(1, "打开回放库"), (2, "设置"), (3, "退出本地服务")]
                {
                    AppendMenuW(menu, MF_STRING, id, wide(label).as_ptr());
                }
                let mut pt = POINT::default();
                GetCursorPos(&mut pt);
                SetForegroundWindow(hwnd);
                let action = TrackPopupMenu(
                    menu,
                    TPM_RETURNCMD | TPM_RIGHTBUTTON,
                    pt.x,
                    pt.y,
                    0,
                    hwnd,
                    null(),
                );
                DestroyMenu(menu);
                match action {
                    1 => browser(false),
                    2 => browser(true),
                    3 => {
                        DestroyWindow(hwnd);
                    }
                    _ => {}
                }
            }
            WM_DESTROY => {
                notify(hwnd, NIM_DELETE);
                PostQuitMessage(0);
            }
            _ if Some(&msg) == RESTART.get() => {
                notify(hwnd, NIM_ADD);
            }
            _ => return DefWindowProcW(hwnd, msg, w, l),
        }
        0
    }
}
pub fn tray(root: &Path, url: String, silent: bool) -> Result<()> {
    let _ = URL.set(url);
    // 窗口和托盘图标归主线程所有，回调持续到窗口销毁。
    unsafe {
        let class = wide("WbrLocalTray");
        let instance = GetModuleHandleW(null());
        let _ = RESTART.set(RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()));
        let wc = WNDCLASSW {
            lpfnWndProc: Some(window),
            hInstance: instance,
            lpszClassName: class.as_ptr(),
            ..std::mem::zeroed()
        };
        ensure!(RegisterClassW(&wc) != 0, "无法创建窗口类");
        let hwnd = CreateWindowExW(
            0,
            class.as_ptr(),
            title(root).as_ptr(),
            0,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        ensure!(!hwnd.is_null(), "无法初始化托盘");
        ensure!(
            notify(hwnd, NIM_ADD),
            "无法添加托盘图标，请检查 Windows 资源管理器"
        );
        crate::upgrade::ready(root)?;
        if !silent {
            browser(false)
        }
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    Ok(())
}

pub fn backup_alert(root: &Path) {
    tray_alert(
        root,
        env!("WBR_NAME"),
        "回放备份遇到问题，请打开回放库检查目录及剩余空间。",
        NIIF_WARNING,
    );
}
fn tray_alert(root: &Path, heading: &str, message: &str, flags: u32) {
    unsafe {
        let hwnd = FindWindowW(wide("WbrLocalTray").as_ptr(), title(root).as_ptr());
        if hwnd.is_null() {
            return;
        }
        let mut info = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_INFO,
            dwInfoFlags: flags,
            ..std::mem::zeroed()
        };
        for (dst, src) in info.szInfoTitle[..63]
            .iter_mut()
            .zip(heading.encode_utf16())
        {
            *dst = src
        }
        for (dst, src) in info.szInfo[..255].iter_mut().zip(message.encode_utf16()) {
            *dst = src
        }
        Shell_NotifyIconW(NIM_MODIFY, &info);
    }
}

// 只管理当前用户、当前程序路径对应的一条启动项。
pub fn startup(change: Option<bool>) -> Result<bool> {
    use sha2::{Digest, Sha256};
    use windows_sys::Win32::System::Registry::*;
    let exe = crate::upgrade::home()?.join("wbr-local.exe");
    let path = exe
        .to_str()
        .ok_or_else(|| anyhow::anyhow!("程序路径无法转换"))?;
    let name = wide(format!(
        "WBRLocal_{:.16}",
        format!("{:x}", Sha256::digest(path.to_lowercase().as_bytes()))
    ));
    let key_path = wide(r"Software\Microsoft\Windows\CurrentVersion\Run");
    let value = wide(format!("\"{path}\" --silent"));
    if change == Some(true) {
        ensure!(
            std::env::var_os("WBR_DATA_DIR").is_none(),
            "使用自定义环境变量时请自行设置启动项"
        );
        ensure!(value.len() <= 260, "自启路径过长，请移至较短的目录")
    }
    unsafe {
        let mut buf = [0u16; 512];
        let mut len = std::mem::size_of_val(&buf) as u32;
        let status = RegGetValueW(
            HKEY_CURRENT_USER,
            key_path.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            buf.as_mut_ptr().cast(),
            &mut len,
        );
        ensure!(
            status == ERROR_SUCCESS || status == ERROR_FILE_NOT_FOUND,
            "无法读取自启选项"
        );
        let old = status == ERROR_SUCCESS;
        if old {
            ensure!(
                buf.get(..len as usize / 2) == Some(value.as_slice()),
                "启动项内容已变化，已保留系统设置"
            )
        }
        let Some(enabled) = change else {
            return Ok(old);
        };
        if old == enabled {
            return Ok(old);
        }
        let mut key = null_mut();
        ensure!(
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                key_path.as_ptr(),
                0,
                KEY_SET_VALUE,
                &mut key
            ) == ERROR_SUCCESS,
            "无法打开当前用户启动设置"
        );
        let result = if enabled {
            RegSetValueExW(
                key,
                name.as_ptr(),
                0,
                REG_SZ,
                value.as_ptr().cast(),
                (value.len() * 2) as u32,
            )
        } else {
            RegDeleteValueW(key, name.as_ptr())
        };
        RegCloseKey(key);
        ensure!(result == ERROR_SUCCESS, "更新登录启动项失败");
        Ok(enabled)
    }
}

pub fn request_exit(root: &Path) -> Result<()> {
    unsafe {
        let hwnd = FindWindowW(wide("WbrLocalTray").as_ptr(), title(root).as_ptr());
        ensure!(
            !hwnd.is_null() && PostMessageW(hwnd, WM_CLOSE, 0, 0) != 0,
            "无法关闭托盘，请手动退出"
        );
    }
    Ok(())
}

pub fn post_battle(root: &Path) -> bool {
    unsafe {
        let hwnd = FindWindowW(wide("WbrLocalTray").as_ptr(), title(root).as_ptr());
        !hwnd.is_null() && PostMessageW(hwnd, POPUP, 0, 0) != 0
    }
}

#[cfg(test)]
mod instance_tests {
    use super::*;
    #[test]
    #[ignore = "需要交互式 Windows 桌面，依次选择测试目录并取消"]
    fn native_directory_picker() -> Result<()> {
        let expected = std::env::var_os("WBR_TEST_FOLDER").unwrap();
        let chosen = select_dir("选择回放文件夹（验证）")?;
        assert_eq!(chosen, Some(crate::library::normal(Path::new(&expected))?));
        assert_eq!(select_dir("选择备份文件夹（验证）")?, None);
        Ok(())
    }

    #[test]
    fn concurrent_process() -> Result<()> {
        const TEST_KEY: &str = "WBR_TEST_INSTANCE_KEY";
        if let Ok(name) = std::env::var(TEST_KEY) {
            assert!(session_guard(&name)?.is_none());
            return Ok(());
        }
        let name = format!(r"Local\WbrTest.{}", uuid::Uuid::new_v4());
        let first = session_guard(&name)?.unwrap();
        let tmp = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir(&tmp)?;
        let status = std::process::Command::new(std::env::current_exe()?)
            .current_dir(&tmp)
            .args(["--exact", "desktop::instance_tests::concurrent_process"])
            .env(TEST_KEY, &name)
            .status()?;
        std::fs::remove_dir(tmp)?;
        assert!(status.success());
        drop(first);
        assert!(session_guard(&name)?.is_some());
        Ok(())
    }
}
