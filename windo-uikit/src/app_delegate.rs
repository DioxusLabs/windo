use block2::DynBlock;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{MainThreadMarker, MainThreadOnly, define_class};
use objc2_foundation::{
    NSArray, NSDictionary, NSObject, NSObjectProtocol, NSURL, NSUserActivity,
    NSUserActivityTypeBrowsingWeb,
};
#[allow(deprecated)]
use objc2_ui_kit::UIApplicationOpenURLOptionsKey;
use objc2_ui_kit::{UIApplication, UIApplicationDelegate, UIResponder, UIUserActivityRestoring};
use tracing::debug_span;

use crate::app_state;

define_class!(
    #[unsafe(super(UIResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "WinitApplicationDelegate"]
    #[derive(Debug)]
    pub(crate) struct WinitApplicationDelegate;

    unsafe impl NSObjectProtocol for WinitApplicationDelegate {}

    #[allow(deprecated)]
    unsafe impl UIApplicationDelegate for WinitApplicationDelegate {
        #[unsafe(method(application:openURL:options:))]
        unsafe fn application_open_url_options(
            &self,
            app: &UIApplication,
            url: &NSURL,
            _options: &NSDictionary<UIApplicationOpenURLOptionsKey, AnyObject>,
        ) -> bool {
            let _entered = debug_span!("application:openURL:options:").entered();
            if let Some(url) = url.absoluteString().map(|s| s.to_string()) {
                let mtm = MainThreadMarker::from(app);
                app_state::handle_open_urls(mtm, vec![url]).is_handled()
            } else {
                false
            }
        }

        #[unsafe(method(application:continueUserActivity:restorationHandler:))]
        fn application_continue_user_activity(
            &self,
            application: &UIApplication,
            user_activity: &NSUserActivity,
            _restoration_handler: &DynBlock<
                dyn Fn(*mut NSArray<ProtocolObject<dyn UIUserActivityRestoring>>),
            >,
        ) -> bool {
            let _entered =
                debug_span!("application:continueUserActivity:restorationHandler:").entered();
            let browsing_web = unsafe { NSUserActivityTypeBrowsingWeb };
            if &*user_activity.activityType() != browsing_web {
                false
            } else if let Some(url) = user_activity
                .webpageURL()
                .and_then(|url| url.absoluteString())
                .map(|s| s.to_string())
            {
                let mtm = MainThreadMarker::from(application);
                app_state::handle_open_urls(mtm, vec![url]).is_handled()
            } else {
                false
            }
        }
    }
);
