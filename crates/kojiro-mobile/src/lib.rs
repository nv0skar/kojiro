//! iOS / Android entry points, in Rust only (no Swift, Objective-C, Java or Xcode/Gradle
//! projects). Both hand a mobile gpui platform (`gpui-pre-mobile`, fetched by `cargo xtask
//! mobile-deps`) to the shared `kojiro::launch`, so the app is the same code as on desktop; the form factor follows the screen.
//!
//! Status: written against gpui-pre-mobile's documented entry contract but **not compiled** for
//! these targets on the development machine (no iOS/Android Rust targets installed).
//! Build with cargo-only tooling, e.g. `x build --platform android|ios` (xbuild).

/// Android: `android-activity` (NativeActivity) calls this on its native thread.
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
fn android_main(app: android_activity::AndroidApp) {
    use std::rc::Rc;
    use gpui_pre_mobile::android::jni;

    if let Some(p) = app.internal_data_path() {
        kojiro_core::store::set_data_dir(p.join("kojiro"));
    }
    jni::init_platform(&app);
    let platform = jni::shared_platform().expect("android platform");
    // `run` registers the launch callback; the event loop below drives it.
    kojiro::launch(gpui_kit::Application::with_platform(Rc::new(platform)));
    jni::run_event_loop(&app);
}

/// iOS: a Rust-defined `UIApplicationDelegate` forwards lifecycle events to gpui-pre-mobile's C
/// ABI; `UIApplicationMain` is started from Rust's `main`.
#[cfg(target_os = "ios")]
pub fn ios_main() -> ! {
    use objc2::{MainThreadMarker, define_class, msg_send, rc::Retained, runtime::NSObject, ClassType};
    use objc2_foundation::NSString;
    use objc2_ui_kit::{UIApplication, UIApplicationMain};
    use gpui_pre_mobile::ios::ffi;

    define_class!(
        #[unsafe(super(NSObject))]
        #[name = "KojiroAppDelegate"]
        struct AppDelegate;

        impl AppDelegate {
            #[unsafe(method(application:didFinishLaunchingWithOptions:))]
            fn did_finish(&self, _app: &UIApplication, _opts: *mut NSObject) -> bool {
                let state = ffi::gpui_ios_initialize();
                kojiro::launch(gpui_kit::Application::with_platform(gpui_pre_mobile::current_platform(false)));
                ffi::gpui_ios_did_finish_launching(state);
                true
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

    let mtm = MainThreadMarker::new().expect("main thread");
    let _: Retained<AppDelegate> = unsafe { msg_send![AppDelegate::alloc(mtm), init] };
    UIApplicationMain(std::ptr::null_mut(), None, Some(&NSString::from_str("KojiroAppDelegate")), mtm);
}
