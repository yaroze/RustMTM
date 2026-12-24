//! Small icons of executables, as RGBA pixels.

use std::path::Path;

use objc2::AllocAnyThread;
use objc2_app_kit::{NSBitmapImageRep, NSDeviceRGBColorSpace, NSGraphicsContext, NSWorkspace};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

/// An icon image: `size` x `size` RGBA pixels, not premultiplied. Small
/// icons are 16 px at 100 % display scale and larger on scaled displays.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IconImage {
    pub size: u32,
    pub rgba: Vec<u8>,
}

const SIZE: u32 = 32;

/// The app a program belongs to: the innermost `.app` folder it is in.
pub(crate) fn bundle_of(path: &str) -> Option<&Path> {
    Path::new(path)
        .ancestors()
        .find(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("app")))
}

/// The icon Finder shows for the program at `path`, or for the app it is
/// in; `None` for programs without one of their own.
pub fn small_icon(path: &str) -> Option<IconImage> {
    let app = bundle_of(path)?.to_str()?;
    objc2::rc::autoreleasepool(|_| draw(app))
}

fn draw(path: &str) -> Option<IconImage> {
    let image = NSWorkspace::sharedWorkspace().iconForFile(&NSString::from_str(path));
    let side = SIZE as isize;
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
    let context = NSGraphicsContext::graphicsContextWithBitmapImageRep(&bitmap)?;
    // The current context is this thread's own.
    NSGraphicsContext::saveGraphicsState_class();
    NSGraphicsContext::setCurrentContext(Some(&context));
    let side = f64::from(SIZE);
    image.drawInRect(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(side, side)));
    context.flushGraphics();
    NSGraphicsContext::restoreGraphicsState_class();

    let data = bitmap.bitmapData();
    if data.is_null() {
        return None;
    }
    let len = (SIZE * SIZE * 4) as usize;
    // SAFETY: the bitmap was made with this size and row length, and lives.
    let mut rgba = unsafe { std::slice::from_raw_parts(data, len) }.to_vec();
    unpremultiply(&mut rgba);
    Some(IconImage { size: SIZE, rgba })
}

fn unpremultiply(rgba: &mut [u8]) {
    for pixel in rgba.as_chunks_mut::<4>().0 {
        let alpha = u32::from(pixel[3]);
        if alpha != 0 && alpha != 255 {
            for c in &mut pixel[..3] {
                *c = (u32::from(*c) * 255 / alpha).min(255) as u8;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_innermost_app() {
        let nested = "/Applications/A.app/Contents/Helpers/B.app/Contents/MacOS/B";
        let app = bundle_of(nested).unwrap();
        assert!(app.ends_with("Helpers/B.app"));
        assert_eq!(bundle_of("/usr/bin/ssh"), None);
    }

    #[test]
    fn undoes_the_alpha() {
        let mut p = [64, 0, 128, 128, 9, 9, 9, 0, 7, 7, 7, 255];
        unpremultiply(&mut p);
        assert_eq!(p, [127, 0, 255, 128, 9, 9, 9, 0, 7, 7, 7, 255]);
    }

    #[test]
    fn finder_has_an_icon() {
        let path = "/System/Library/CoreServices/Finder.app/Contents/MacOS/Finder";
        let icon = small_icon(path).unwrap();
        assert_eq!(icon.rgba.len(), 32 * 32 * 4);
        assert!(icon.rgba.iter().any(|b| *b != 0));
    }
}
