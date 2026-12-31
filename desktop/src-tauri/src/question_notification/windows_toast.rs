//! Issue #3111 — a question's notification on Windows, whose click reaches the
//! app from the notification centre too.
//!
//! The notification plugin hears a click only while the toast is on screen: it
//! stops at the toast's first event, and leaving the screen is one. Keeping the
//! toast's own `Activated` handler does not help (measured on Windows Server
//! 2025): once the toast is in the notification centre, Windows reports a click
//! to the COM class registered for the app, or to nobody. So the app posts the
//! toast itself, with the agent in the toast's `launch` text, and registers that
//! class. Windows hands it the text of a click wherever the toast was, and
//! starts the app for one when it is not running.
//!
//! The registry entries are the user's own and last until sign-out: the app
//! writes them at each start, so an uninstalled app leaves none behind.
//!
//! Nothing here names a `tauri::Runtime`, so the tests can run on Windows
//! (`Cargo.toml`, the `test` feature of `tauri`).

use std::path::{MAIN_SEPARATOR as SEP, Path};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::thread::JoinHandle;

use serde_json::Value;
use windows::Data::Xml::Dom::XmlDocument;
use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};
use windows::Win32::Foundation::CLASS_E_NOAGGREGATION;
use windows::Win32::System::Com::{
    CLSCTX_LOCAL_SERVER, COINIT_MULTITHREADED, CoInitializeEx, CoRegisterClassObject,
    CoRevokeClassObject, CoUninitialize, IClassFactory, IClassFactory_Impl, REGCLS_MULTIPLEUSE,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_CREATE_SUB_KEY, KEY_SET_VALUE, REG_OPEN_CREATE_OPTIONS,
    REG_OPTION_NON_VOLATILE, REG_OPTION_VOLATILE, REG_SZ, RegCloseKey, RegCreateKeyExW,
    RegSetValueExW,
};
use windows::Win32::UI::Notifications::{
    INotificationActivationCallback, INotificationActivationCallback_Impl,
    NOTIFICATION_USER_INPUT_DATA,
};
use windows::core::{
    BOOL, GUID, HSTRING, IUnknown, Interface, PCWSTR, Ref, Result, h, implement, w,
};

/// The class Windows reports a click to. Its own, and never to be reused.
const ACTIVATOR: GUID = GUID::from_u128(0x1448b248_2550_4920_89c1_04cabf46b912);

type OnClick = Arc<dyn Fn(Value) + Send + Sync>;

/// Whether this copy may post toasts as the installed app. A copy cargo built
/// may not: Windows shows a toast only for an app with a Start menu entry. The
/// plugin, which posts for such a copy, draws the same line.
pub(super) fn installed() -> bool {
    std::env::current_exe().is_ok_and(|exe| exe.parent().is_some_and(is_installed_in))
}

fn is_installed_in(folder: &Path) -> bool {
    let folder = folder.display().to_string();
    !["debug", "release"]
        .iter()
        .any(|profile| folder.ends_with(&format!("{SEP}target{SEP}{profile}")))
}

/// Post a toast whose click hands `agent` to the listener.
pub(super) fn show(app_id: &str, title: &str, body: &str, agent: &Value) -> Result<()> {
    let toast = ToastNotification::CreateToastNotification(&document(title, body, agent)?)?;
    ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(app_id))?.Show(&toast)
}

fn document(title: &str, body: &str, agent: &Value) -> Result<XmlDocument> {
    let document = XmlDocument::new()?;
    // Only this template reports a click to the class.
    document.LoadXml(h!(
        "<toast><visual><binding template='ToastGeneric'><text/><text/></binding></visual></toast>"
    ))?;
    document
        .DocumentElement()?
        .SetAttribute(h!("launch"), &HSTRING::from(agent.to_string()))?;
    let texts = document.GetElementsByTagName(h!("text"))?;
    texts.Item(0)?.SetInnerText(&HSTRING::from(title))?;
    texts.Item(1)?.SetInnerText(&HSTRING::from(body))?;
    Ok(document)
}

/// The registered class. Dropping it stops the reports, and lets a later click
/// start the app anew.
pub(super) struct Activator {
    stop: Option<mpsc::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

/// Tell Windows to report clicks on `app_id`'s toasts to this app, and call
/// `on_click` with the agent of each.
pub(super) fn listen(app_id: &str, on_click: OnClick) -> Result<Activator> {
    let activator = Activator::start(ACTIVATOR, on_click)?;
    register(app_id, &std::env::current_exe()?)?;
    Ok(activator)
}

impl Activator {
    /// The class lives on a thread of its own, because it needs one in COM's
    /// multithreaded apartment for as long as it is registered.
    fn start(class: GUID, on_click: OnClick) -> Result<Self> {
        let (stop, stopped) = mpsc::channel::<()>();
        let (ready, registered) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("notification-clicks".into())
            .spawn(move || {
                // SAFETY: balanced by `CoUninitialize` below, on this thread.
                if let Err(error) = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.ok() {
                    let _ = ready.send(Err(error));
                    return;
                }
                let factory: IClassFactory = Factory(on_click).into();
                // SAFETY: `factory` outlives the registration, revoked below.
                let cookie = unsafe {
                    CoRegisterClassObject(&class, &factory, CLSCTX_LOCAL_SERVER, REGCLS_MULTIPLEUSE)
                };
                match cookie {
                    Ok(cookie) => {
                        let _ = ready.send(Ok(()));
                        // Ends when the sender is dropped.
                        let _ = stopped.recv();
                        // SAFETY: the cookie of the registration above.
                        let _ = unsafe { CoRevokeClassObject(cookie) };
                    }
                    Err(error) => {
                        let _ = ready.send(Err(error));
                    }
                }
                drop(factory);
                // SAFETY: see `CoInitializeEx` above.
                unsafe { CoUninitialize() };
            })?;
        let activator = Self {
            stop: Some(stop),
            thread: Some(thread),
        };
        registered
            .recv()
            .unwrap_or_else(|_| Err(windows::Win32::Foundation::E_UNEXPECTED.into()))?;
        Ok(activator)
    }
}

impl Drop for Activator {
    fn drop(&mut self) {
        self.stop.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The registration of the running app, if it listens.
static LISTENING: Mutex<Option<Activator>> = Mutex::new(None);

/// Whether a click on a toast [`show`] posts reaches this app.
pub(super) fn listening() -> bool {
    LISTENING
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .is_some()
}

pub(super) fn keep(activator: Activator) {
    *LISTENING.lock().unwrap_or_else(PoisonError::into_inner) = Some(activator);
}

pub(super) fn stop() {
    let activator = LISTENING
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take();
    drop(activator);
}

#[implement(IClassFactory)]
struct Factory(OnClick);

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(
        &self,
        outer: Ref<IUnknown>,
        interface: *const GUID,
        object: *mut *mut core::ffi::c_void,
    ) -> Result<()> {
        if outer.is_some() {
            return Err(CLASS_E_NOAGGREGATION.into());
        }
        let callback: INotificationActivationCallback = Callback(Arc::clone(&self.0)).into();
        // SAFETY: COM passes both pointers and they are valid for this call.
        unsafe { callback.query(interface, object).ok() }
    }

    fn LockServer(&self, _lock: BOOL) -> Result<()> {
        Ok(())
    }
}

#[implement(INotificationActivationCallback)]
struct Callback(OnClick);

impl INotificationActivationCallback_Impl for Callback_Impl {
    fn Activate(
        &self,
        _app_id: &PCWSTR,
        launch: &PCWSTR,
        _data: *const NOTIFICATION_USER_INPUT_DATA,
        _count: u32,
    ) -> Result<()> {
        let launch = if launch.is_null() {
            String::new()
        } else {
            // SAFETY: COM passes a string that ends in a NUL.
            String::from_utf16_lossy(unsafe { launch.as_wide() })
        };
        // A toast that names no agent still brings the app forward.
        (self.0)(serde_json::from_str(&launch).unwrap_or(Value::Null));
        Ok(())
    }
}

/// Name the class as the one for `app_id`'s toasts, and `exe` as the program
/// that has it.
fn register(app_id: &str, exe: &Path) -> Result<()> {
    let class = format!("{{{ACTIVATOR:?}}}");
    set_value(
        w!("Software\\Classes\\AppUserModelId"),
        app_id,
        w!("CustomActivator"),
        &class,
    )?;
    set_value(
        w!("Software\\Classes\\CLSID"),
        &format!("{class}\\LocalServer32"),
        PCWSTR::null(),
        &format!("\"{}\"", exe.display()),
    )
}

/// Set a value of the key `path` under `parent`, in keys that go at sign-out.
/// `parent` is shared with other programs, so it is an ordinary key: Windows
/// allows only keys that go at sign-out inside one that does.
fn set_value(parent: PCWSTR, path: &str, name: PCWSTR, value: &str) -> Result<()> {
    let path = HSTRING::from(path);
    let parent = Key::create(HKEY_CURRENT_USER, parent, REG_OPTION_NON_VOLATILE)?;
    let key = Key::create(parent.0, PCWSTR(path.as_ptr()), REG_OPTION_VOLATILE)?;
    let value: Vec<u8> = value
        .encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect();
    // SAFETY: the key is open, and `name` is null or ends in a NUL.
    unsafe { RegSetValueExW(key.0, name, None, REG_SZ, Some(&value)) }.ok()
}

struct Key(HKEY);

impl Key {
    fn create(parent: HKEY, path: PCWSTR, options: REG_OPEN_CREATE_OPTIONS) -> Result<Self> {
        let mut key = HKEY::default();
        // SAFETY: `path` ends in a NUL and `key` receives the handle.
        unsafe {
            RegCreateKeyExW(
                parent,
                path,
                None,
                PCWSTR::null(),
                options,
                KEY_SET_VALUE | KEY_CREATE_SUB_KEY,
                None,
                &mut key,
                None,
            )
        }
        .ok()?;
        Ok(Self(key))
    }
}

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: a handle this owns.
        let _ = unsafe { RegCloseKey(self.0) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use windows::Win32::System::Com::CoCreateInstance;

    /// Issue #3111: what Windows does for a click on a toast, wherever the toast
    /// is. It asks for the class and hands it the toast's `launch` text, and the
    /// app hears the agent the toast was posted for, quotes and all.
    #[test]
    fn a_click_windows_reports_names_the_toasts_agent() {
        // Not the app's own class, which a running app on this machine may have.
        let class = GUID::from_u128(0x5b0e8a53_7f0c_4a39_8d1e_3111_0000_0001);
        let (sender, heard) = mpsc::channel();
        let sender = Mutex::new(sender);
        let activator = Activator::start(
            class,
            Arc::new(move |agent| {
                let _ = sender.lock().unwrap().send(agent);
            }),
        )
        .unwrap();
        let agent = serde_json::json!({ "deckId": "deck-\"a\" <&>", "agentId": "7" });
        let toast = document("Question <1>", "a & \"b\"", &agent).unwrap();
        let launch = toast
            .DocumentElement()
            .unwrap()
            .GetAttribute(h!("launch"))
            .unwrap();
        let texts = toast.GetElementsByTagName(h!("text")).unwrap();
        assert_eq!(texts.Item(0).unwrap().InnerText().unwrap(), "Question <1>");
        assert_eq!(texts.Item(1).unwrap().InnerText().unwrap(), "a & \"b\"");

        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok().unwrap();
            let callback: INotificationActivationCallback =
                CoCreateInstance(&class, None, CLSCTX_LOCAL_SERVER).unwrap();
            callback
                .Activate(w!("app"), PCWSTR(launch.as_ptr()), &[])
                .unwrap();
            callback.Activate(w!("app"), w!("no agent"), &[]).unwrap();
        }
        assert_eq!(heard.recv_timeout(Duration::from_secs(10)).unwrap(), agent);
        assert_eq!(
            heard.recv_timeout(Duration::from_secs(10)).unwrap(),
            Value::Null
        );

        drop(activator);
        let gone: Result<INotificationActivationCallback> =
            unsafe { CoCreateInstance(&class, None, CLSCTX_LOCAL_SERVER) };
        assert!(gone.is_err(), "the class outlived its registration");
    }

    #[test]
    fn a_copy_cargo_built_leaves_its_toasts_to_the_plugin() {
        assert!(!is_installed_in(Path::new(r"C:\src\deck\target\debug")));
        assert!(!is_installed_in(Path::new(r"C:\src\deck\target\release")));
        assert!(is_installed_in(Path::new(
            r"C:\Users\a\AppData\Local\DOT Deck"
        )));
    }
}
