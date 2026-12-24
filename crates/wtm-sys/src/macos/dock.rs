//! The app's icon in the Dock: a picture of our own in its place, and a
//! submenu in the menu the Dock shows for it.

use std::ffi::c_void;
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, Imp, Sel};
use objc2::{AllocAnyThread, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSBitmapImageRep, NSControlStateValueOff, NSControlStateValueOn,
    NSDeviceRGBColorSpace, NSImage, NSMenu, NSMenuItem,
};
use objc2_foundation::{NSObject, NSSize, NSString};

/// A square picture, `size` x `size` RGBA pixels. Pixels are either opaque
/// or premultiplied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picture {
    pub size: usize,
    pub rgba: Vec<u8>,
}

/// What the main thread shows next; `Some(None)` is the app's own icon.
/// Only the newest waits, however long the main thread is busy.
static NEXT: Mutex<Option<Option<Picture>>> = Mutex::new(None);

fn next() -> MutexGuard<'static, Option<Option<Picture>>> {
    NEXT.lock().unwrap_or_else(PoisonError::into_inner)
}

unsafe extern "C" {
    static _dispatch_main_q: c_void;
    fn dispatch_async_f(
        queue: *const c_void,
        context: *mut c_void,
        work: extern "C" fn(*mut c_void),
    );
}

/// Runs `work` on the main thread, once it gets to it.
pub fn on_main(work: impl FnOnce() + Send + 'static) {
    extern "C" fn run(work: *mut c_void) {
        // SAFETY: the box made below, handed over once.
        let work = unsafe { Box::from_raw(work.cast::<Box<dyn FnOnce() + Send>>()) };
        work();
    }
    let work: Box<Box<dyn FnOnce() + Send>> = Box::new(Box::new(work));
    // SAFETY: the main queue always exists, and `run` takes the box back.
    unsafe { dispatch_async_f(&raw const _dispatch_main_q, Box::into_raw(work).cast(), run) };
}

/// Shows `picture` in the Dock, or the app's own icon for `None`. May be
/// called on any thread; the main thread does it, also while the window is
/// hidden.
pub fn show(picture: Option<Picture>) {
    if next().replace(picture).is_none() {
        // SAFETY: the main queue always exists, and `show_next` uses no
        // context.
        unsafe { dispatch_async_f(&raw const _dispatch_main_q, std::ptr::null_mut(), show_next) };
    }
}

extern "C" fn show_next(_: *mut c_void) {
    if let (Some(picture), Some(main)) = (next().take(), MainThreadMarker::new()) {
        objc2::rc::autoreleasepool(|_| {
            let image = picture.as_ref().and_then(image);
            // SAFETY: on the main thread; without an image the app's own
            // icon returns.
            unsafe {
                NSApplication::sharedApplication(main).setApplicationIconImage(image.as_deref())
            };
        });
    }
}

fn image(picture: &Picture) -> Option<Retained<NSImage>> {
    let side = isize::try_from(picture.size).ok()?;
    if side == 0 || picture.rgba.len() != picture.size * picture.size * 4 {
        return None;
    }
    // SAFETY: with no planes given, the bitmap allocates its own.
    let bitmap = unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(),
            std::ptr::null_mut(),
            side,
            side,
            8,
            4,
            true,
            false,
            NSDeviceRGBColorSpace,
            side * 4,
            32,
        )
    }?;
    let data = bitmap.bitmapData();
    if data.is_null() {
        return None;
    }
    // SAFETY: the bitmap was made with this size and row length.
    unsafe { std::ptr::copy_nonoverlapping(picture.rgba.as_ptr(), data, picture.rgba.len()) };
    let points = picture.size as f64 / 2.0;
    let image = NSImage::initWithSize(NSImage::alloc(), NSSize::new(points, points));
    image.addRepresentation(&bitmap);
    Some(image)
}

/// The submenu added to the Dock's menu.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Choices {
    pub title: String,
    pub items: Vec<String>,
    pub selected: usize,
}

struct Source {
    choices: Box<dyn Fn() -> Choices + Send + Sync>,
    chosen: Box<dyn Fn(usize) + Send + Sync>,
}

static SOURCE: OnceLock<Source> = OnceLock::new();

define_class!(
    // SAFETY: NSObject has no rules for subclasses, and this one has no Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "RustMTMDockMenuTarget"]
    struct Target;

    impl Target {
        #[unsafe(method(chooseDockIcon:))]
        fn choose(&self, item: &NSMenuItem) {
            if let (Some(source), Ok(index)) = (SOURCE.get(), usize::try_from(item.tag())) {
                (source.chosen)(index);
            }
        }
    }
);

thread_local! {
    /// Menu items do not keep their target alive.
    static TARGET: std::cell::OnceCell<Retained<Target>> = const { std::cell::OnceCell::new() };
}

fn menu(main: MainThreadMarker, choices: &Choices) -> Retained<NSMenu> {
    let target = TARGET.with(|t| {
        t.get_or_init(|| {
            // SAFETY: NSObject's plain initializer.
            unsafe { msg_send![Target::alloc(main), init] }
        })
        .clone()
    });
    let items = NSMenu::new(main);
    for (index, title) in choices.items.iter().enumerate() {
        let item = NSMenuItem::new(main);
        item.setTitle(&NSString::from_str(title));
        item.setTag(index as isize);
        item.setState(if index == choices.selected {
            NSControlStateValueOn
        } else {
            NSControlStateValueOff
        });
        // SAFETY: the target lives as long as the thread and has the method.
        unsafe {
            item.setTarget(Some(&target));
            item.setAction(Some(sel!(chooseDockIcon:)));
        }
        items.addItem(&item);
    }
    let parent = NSMenuItem::new(main);
    parent.setTitle(&NSString::from_str(&choices.title));
    parent.setSubmenu(Some(&items));
    let menu = NSMenu::new(main);
    menu.addItem(&parent);
    menu
}

extern "C-unwind" fn dock_menu(_: &AnyObject, _: Sel, _: *mut AnyObject) -> *mut NSMenu {
    match (MainThreadMarker::new(), SOURCE.get()) {
        (Some(main), Some(source)) => Retained::autorelease_ptr(menu(main, &(source.choices)())),
        _ => std::ptr::null_mut(),
    }
}

/// Adds a submenu to the Dock's menu: `choices` is asked each time it opens
/// and `chosen` gets the item picked. Both run on the main thread. The app
/// delegate belongs to the window library and has no Dock menu, so the
/// method is added to its class; one it already has stays. Says whether the
/// menu is there.
pub fn add_menu(
    choices: impl Fn() -> Choices + Send + Sync + 'static,
    chosen: impl Fn(usize) + Send + Sync + 'static,
) -> bool {
    let Some(main) = MainThreadMarker::new() else {
        return false;
    };
    let Some(delegate) = NSApplication::sharedApplication(main).delegate() else {
        return false;
    };
    let delegate: &AnyObject = delegate.as_ref();
    // SAFETY: the function has the signature the type string gives: an
    // object result, then self, the selector and one object.
    let added = unsafe {
        objc2::ffi::class_addMethod(
            std::ptr::from_ref(delegate.class()).cast_mut(),
            sel!(applicationDockMenu:),
            std::mem::transmute::<
                extern "C-unwind" fn(&AnyObject, Sel, *mut AnyObject) -> *mut NSMenu,
                Imp,
            >(dock_menu),
            c"@@:@".as_ptr(),
        )
    };
    added.as_bool()
        && SOURCE
            .set(Source {
                choices: Box::new(choices),
                chosen: Box::new(chosen),
            })
            .is_ok()
}

static REOPENED: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

extern "C-unwind" fn should_handle_reopen(
    _: &AnyObject,
    _: Sel,
    _: *mut AnyObject,
    _: Bool,
) -> Bool {
    if let Some(reopened) = REOPENED.get() {
        reopened();
    }
    Bool::YES
}

/// Calls `reopened` on the main thread when the user opens the app while it
/// runs, such as by a click on its Dock icon. Says whether that works.
pub fn on_reopen(reopened: impl Fn() + Send + Sync + 'static) -> bool {
    let Some(main) = MainThreadMarker::new() else {
        return false;
    };
    let Some(delegate) = NSApplication::sharedApplication(main).delegate() else {
        return false;
    };
    let delegate: &AnyObject = delegate.as_ref();
    // SAFETY: the function has the signature the type string gives: a BOOL
    // result, then self, the selector, one object and a BOOL.
    let added = unsafe {
        objc2::ffi::class_addMethod(
            std::ptr::from_ref(delegate.class()).cast_mut(),
            sel!(applicationShouldHandleReopen:hasVisibleWindows:),
            std::mem::transmute::<
                extern "C-unwind" fn(&AnyObject, Sel, *mut AnyObject, Bool) -> Bool,
                Imp,
            >(should_handle_reopen),
            if cfg!(target_arch = "aarch64") {
                c"B@:@B"
            } else {
                c"c@:@c"
            }
            .as_ptr(),
        )
    };
    added.as_bool() && REOPENED.set(Box::new(reopened)).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_becomes_an_image_of_half_its_pixels_in_points() {
        let picture = |size, len| Picture {
            size,
            rgba: vec![255; len],
        };
        let made = image(&picture(64, 64 * 64 * 4)).unwrap();
        assert_eq!(made.size(), NSSize::new(32.0, 32.0));
        assert!(image(&picture(64, 7)).is_none(), "too few pixels");
        assert!(image(&picture(0, 0)).is_none());
    }
}
