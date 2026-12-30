use std::ptr::NonNull;

use block2::DynBlock;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{NSApplication, NSApplicationDelegate, NSUserActivityRestoring};
use objc2_foundation::{
    NSArray, NSObject, NSObjectProtocol, NSURL, NSUserActivity, NSUserActivityTypeBrowsingWeb,
};
use tracing::debug_span;

use crate::app_state::AppState;

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "WinitApplicationDelegate"]
    #[derive(Debug)]
    pub(crate) struct WinitApplicationDelegate;

    unsafe impl NSObjectProtocol for WinitApplicationDelegate {}

    unsafe impl NSApplicationDelegate for WinitApplicationDelegate {
        #[unsafe(method(application:openURLs:))]
        fn application_open_urls(&self, application: &NSApplication, urls: &NSArray<NSURL>) {
            let _entered = debug_span!("application:openURLs:").entered();
            let mtm = MainThreadMarker::from(application);
            let urls: Vec<String> = urls
                .iter()
                .filter_map(|url| url.absoluteString().map(|s| s.to_string()))
                .collect();
            AppState::get(mtm).open_urls(urls);
        }

        #[unsafe(method(application:continueUserActivity:restorationHandler:))]
        fn application_continue_user_activity(
            &self,
            application: &NSApplication,
            user_activity: &NSUserActivity,
            _restoration_handler: &DynBlock<
                dyn Fn(NonNull<NSArray<ProtocolObject<dyn NSUserActivityRestoring>>>),
            >,
        ) -> bool {
            let _entered = debug_span!("application:continueUserActivity:restorationHandler:")
                .entered();
            let browsing_web = unsafe { NSUserActivityTypeBrowsingWeb };
            if &*user_activity.activityType() != browsing_web {
                false
            } else if let Some(url) = user_activity
                .webpageURL()
                .and_then(|url| url.absoluteString())
                .map(|s| s.to_string())
            {
                let mtm = MainThreadMarker::from(application);
                AppState::get(mtm).open_urls(vec![url])
            } else {
                false
            }
        }
    }
);

impl WinitApplicationDelegate {
    pub(crate) fn new(mtm: MainThreadMarker) -> Retained<Self> {
        unsafe { msg_send![super(Self::alloc(mtm).set_ivars(())), init] }
    }
}
