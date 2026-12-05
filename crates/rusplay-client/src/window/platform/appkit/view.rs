use objc2::{
    MainThreadMarker, MainThreadOnly, define_class, msg_send, rc::Retained, runtime::NSObject,
};
use objc2_app_kit::{NSResponder, NSView};
use objc2_foundation::{NSPoint, NSRect};
use objc2_quartz_core::{CALayer, CAMetalLayer};

define_class!(
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "RusplayStreamView"]
    pub(super) struct StreamView;

    impl StreamView {
        #[unsafe(method(hitTest:))]
        fn hit_test(&self, _point: NSPoint) -> *mut NSView {
            std::ptr::null_mut()
        }

        #[unsafe(method_id(makeBackingLayer))]
        fn make_backing_layer(&self) -> Retained<CALayer> {
            Retained::into_super(CAMetalLayer::new())
        }

        #[unsafe(method(wantsUpdateLayer))]
        fn wants_update_layer(&self) -> bool {
            true
        }

        #[unsafe(method(updateLayer))]
        fn update_layer(&self) {}

        #[unsafe(method(isOpaque))]
        fn is_opaque(&self) -> bool {
            true
        }

        #[unsafe(method(viewDidChangeBackingProperties))]
        fn view_did_change_backing_properties(&self) {
            self.match_backing_scale();
        }
    }
);

impl StreamView {
    pub(super) fn new(main: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(main).set_ivars(());

        unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] }
    }

    pub(super) fn match_backing_scale(&self) {
        let (Some(window), Some(layer)) = (self.window(), self.layer()) else {
            return;
        };

        layer.setContentsScale(window.backingScaleFactor());
    }
}
