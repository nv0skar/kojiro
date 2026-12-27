//! iOS / Android entry points, in Rust only (no Swift, Objective-C, Java or Xcode/Gradle
//! projects). Both hand a mobile gpui platform (`gpui-pre-mobile`, fetched by `cargo xtask
//! mobile-deps`) to the shared `kojiro_app::launch`, so the app is the same code as on desktop; the form factor follows the screen.
//!
//! iOS runs on device (`cargo xtask ios` builds the `.ipa`; releases ship it unsigned). The host
//! side gpui-pre-mobile leaves to the app lives here: the app delegate, the display link that
//! drives frames, the safe area (keyboard included) and stderr logging. Android is written
//! against gpui-pre-mobile's entry contract but has not been built.

/// Android: `android-activity` (NativeActivity) calls this on its native thread.
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
fn android_main(app: android_activity::AndroidApp) {
    use std::rc::Rc;
    use gpui_mobile::android::jni;

    if let Some(p) = app.internal_data_path() {
        kojiro_commons::store::set_data_dir(p.join("kojiro"));
    }
    jni::init_platform(&app);
    let platform = jni::shared_platform().expect("android platform");
    // `run` registers the launch callback; the event loop below drives it.
    kojiro_app::launch(gpui_kit::Application::with_platform(Rc::new(platform)));
    jni::run_event_loop(&app);
}

/// `log` records (gpui's and its mobile platform's) on stderr, which the device console shows
/// (`xcrun devicectl device process launch --console`); `RUST_LOG=debug` for more.
#[cfg(target_os = "ios")]
fn log_to_stderr() {
    struct Stderr;
    impl log::Log for Stderr {
        fn enabled(&self, _: &log::Metadata) -> bool { true }
        fn log(&self, r: &log::Record) {
            if self.enabled(r.metadata()) {
                eprintln!("[{} {}] {}", r.level(), r.target(), r.args());
            }
        }
        fn flush(&self) {}
    }
    let level = std::env::var("RUST_LOG").ok().and_then(|l| l.parse().ok()).unwrap_or(log::LevelFilter::Info);
    if log::set_logger(&Stderr).is_ok() {
        log::set_max_level(level);
    }
}

/// iOS: a Rust-defined `UIApplicationDelegate` forwards lifecycle events to gpui-pre-mobile's C
/// ABI; `UIApplicationMain` is started from Rust's `main`.
#[cfg(target_os = "ios")]
pub fn ios_main() -> ! {
    use std::{ffi::c_void, sync::atomic::{AtomicPtr, Ordering}};
    use objc2::{MainThreadMarker, define_class, runtime::NSObject, sel};
    use objc2_foundation::{NSRunLoop, NSRunLoopCommonModes, NSString};
    use objc2_quartz_core::CADisplayLink;
    use objc2_ui_kit::UIApplication;
    use gpui_mobile::ios::ffi;

    define_class!(
        #[unsafe(super(NSObject))]
        #[name = "KojiroAppDelegate"]
        struct AppDelegate;

        impl AppDelegate {
            #[unsafe(method(application:didFinishLaunchingWithOptions:))]
            fn did_finish(&self, _app: &UIApplication, _opts: *mut NSObject) -> bool {
                let state = ffi::gpui_ios_initialize();
                log::info!("kojiro: launching");
                // The keyboard covers the bottom like the home indicator does, only taller.
                kojiro_app::set_safe_area(|| {
                    let (top, bottom, left, right) = gpui_mobile::safe_area_insets();
                    (top, bottom.max(gpui_mobile::keyboard_height()), left, right)
                });
                kojiro_app::launch(gpui_kit::Application::with_platform(gpui_mobile::current_platform(false)));
                ffi::gpui_ios_did_finish_launching(state);
                log::info!("kojiro: launched");
                // gpui draws when the host asks it for a frame: a display link, on every refresh.
                let link = unsafe { CADisplayLink::displayLinkWithTarget_selector(self, sel!(frame:)) };
                unsafe { link.addToRunLoop_forMode(&NSRunLoop::mainRunLoop(), NSRunLoopCommonModes) };
                // Kept for the life of the process.
                std::mem::forget(link);
                true
            }
            /// A frame for gpui's window, every refresh. gpui draws only when something changed, but
            /// its scene animations advance without asking for frames, so the link never pauses.
            #[unsafe(method(frame:))]
            fn frame(&self, _link: &CADisplayLink) {
                let mut window = WINDOW.load(Ordering::Relaxed);
                if window.is_null() {
                    window = ffi::gpui_ios_get_window();
                    if window.is_null() {
                        return;
                    }
                    WINDOW.store(window, Ordering::Relaxed);
                }
                let start = std::time::Instant::now();
                ffi::gpui_ios_request_frame(window);
                // Over most of a 60 Hz refresh: a frame that drops (`RUST_LOG=debug` shows it).
                let took = start.elapsed();
                if took > std::time::Duration::from_millis(12) {
                    log::debug!("kojiro: slow frame {:.1} ms", took.as_secs_f64() * 1e3);
                }
            }
            #[unsafe(method(applicationDidBecomeActive:))]
            fn active(&self, _app: &UIApplication) { ffi::gpui_ios_did_become_active(std::ptr::null_mut()) }
            #[unsafe(method(applicationWillResignActive:))]
            fn resign(&self, _app: &UIApplication) { ffi::gpui_ios_will_resign_active(std::ptr::null_mut()) }
            #[unsafe(method(applicationDidEnterBackground:))]
            fn background(&self, _app: &UIApplication) { ffi::gpui_ios_did_enter_background(std::ptr::null_mut()) }
            #[unsafe(method(applicationWillEnterForeground:))]
            fn foreground(&self, _app: &UIApplication) { ffi::gpui_ios_will_enter_foreground(std::ptr::null_mut()) }
        }
    );

    /// gpui's window, once it exists.
    static WINDOW: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

    // UIKit creates the delegate from its class name (defined above, registered on first use).
    log_to_stderr();
    let mtm = MainThreadMarker::new().expect("main thread");
    let _ = <AppDelegate as objc2::ClassType>::class();
    UIApplication::main(None, Some(&NSString::from_str("KojiroAppDelegate")), mtm)
}
