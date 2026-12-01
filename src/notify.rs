//! Desktop notifications you can click.
//!
//! Inside Disk Diet.app (macOS) they go through Apple's notification center
//! under the app's name, and clicking one opens the app on Stats. Anywhere
//! else they fall back to a plain notification (`osascript` / `notify-send`).

use std::sync::atomic::{AtomicBool, Ordering};

/// Set when a notification was clicked; the app switches to Stats.
pub static OPEN_STATS: AtomicBool = AtomicBool::new(false);

/// True once per click.
pub fn take_open_stats() -> bool {
    OPEN_STATS.swap(false, Ordering::Relaxed)
}

#[cfg(target_os = "macos")]
mod mac {
    use std::sync::mpsc;
    use std::time::Duration;

    use block2::RcBlock;
    use objc2::rc::Retained;
    use objc2::runtime::{Bool, NSObject, ProtocolObject};
    use objc2::{define_class, msg_send, AnyThread, MainThreadMarker};
    use objc2_foundation::{NSBundle, NSError, NSObjectProtocol, NSString};
    use objc2_user_notifications::{
        UNAuthorizationOptions, UNMutableNotificationContent, UNNotification,
        UNNotificationPresentationOptions, UNNotificationRequest, UNNotificationResponse,
        UNNotificationSound, UNUserNotificationCenter, UNUserNotificationCenterDelegate,
    };

    /// Running from inside an app bundle with an identifier. Without one,
    /// the notification center would crash the process.
    pub fn in_bundle() -> bool {
        let exe_in_app = std::env::current_exe()
            .ok()
            .and_then(|p| p.canonicalize().ok())
            .is_some_and(|p| {
                p.ancestors()
                    .any(|a| a.extension().is_some_and(|e| e == "app"))
            });
        exe_in_app && NSBundle::mainBundle().bundleIdentifier().is_some()
    }

    /// Post through the notification center. Waits up to a few seconds so a
    /// short-lived command doesn't exit before it's delivered.
    pub fn post(title: &str, body: &str) -> bool {
        let center = UNUserNotificationCenter::currentNotificationCenter();
        let (tx, rx) = mpsc::channel::<bool>();
        let auth = RcBlock::new(move |granted: Bool, _err: *mut NSError| {
            let _ = tx.send(granted.as_bool());
        });
        center.requestAuthorizationWithOptions_completionHandler(
            UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound,
            &auth,
        );
        if !rx.recv_timeout(Duration::from_secs(30)).unwrap_or(false) {
            return false;
        }
        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str(title));
        content.setBody(&NSString::from_str(body));
        content.setSound(Some(&UNNotificationSound::defaultSound()));
        let id = NSString::from_str(&format!("diskdiet-{}", crate::util::now_secs()));
        let req = UNNotificationRequest::requestWithIdentifier_content_trigger(&id, &content, None);
        let (tx, rx) = mpsc::channel::<bool>();
        let done = RcBlock::new(move |err: *mut NSError| {
            let _ = tx.send(err.is_null());
        });
        center.addNotificationRequest_withCompletionHandler(&req, Some(&done));
        rx.recv_timeout(Duration::from_secs(5)).unwrap_or(false)
    }

    define_class!(
        #[unsafe(super(NSObject))]
        #[name = "DiskDietNotificationDelegate"]
        struct Delegate;

        unsafe impl NSObjectProtocol for Delegate {}

        unsafe impl UNUserNotificationCenterDelegate for Delegate {
            #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
            fn will_present(
                &self,
                _center: &UNUserNotificationCenter,
                _n: &UNNotification,
                handler: &block2::DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
            ) {
                handler.call((UNNotificationPresentationOptions::Banner
                    | UNNotificationPresentationOptions::List
                    | UNNotificationPresentationOptions::Sound,));
            }

            #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
            fn did_receive(
                &self,
                _center: &UNUserNotificationCenter,
                _r: &UNNotificationResponse,
                handler: &block2::DynBlock<dyn Fn()>,
            ) {
                super::OPEN_STATS.store(true, std::sync::atomic::Ordering::Relaxed);
                handler.call(());
            }
        }
    );

    /// Listen for clicks. Call early, before the app finishes launching, so a
    /// click that launched the app is delivered too.
    pub fn listen(_mtm: MainThreadMarker) {
        if !in_bundle() {
            return;
        }
        let d: Retained<Delegate> = unsafe { msg_send![Delegate::alloc(), init] };
        let center = UNUserNotificationCenter::currentNotificationCenter();
        center.setDelegate(Some(ProtocolObject::from_ref(&*d)));
        // The center only keeps a weak reference.
        std::mem::forget(d);
    }
}

/// Show a notification. Clickable when running inside Disk Diet.app.
pub fn send(title: &str, body: &str) -> anyhow::Result<()> {
    #[cfg(target_os = "macos")]
    {
        if mac::in_bundle() && mac::post(title, body) {
            return Ok(());
        }
    }
    crate::alert::plain_notify(title, body)
}

/// In the desktop app: start listening for notification clicks.
pub fn listen_for_clicks() {
    #[cfg(target_os = "macos")]
    if let Some(mtm) = objc2::MainThreadMarker::new() {
        mac::listen(mtm);
    }
}
