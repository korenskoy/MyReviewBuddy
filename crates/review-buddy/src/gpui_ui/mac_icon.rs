use objc2::{AnyThread, MainThreadMarker};
use objc2_app_kit::{NSApplication, NSBitmapImageRep, NSColorSpace, NSImage};
use objc2_foundation::NSData;

pub(super) fn install(verify: bool) -> bool {
    let Some(main) = MainThreadMarker::new() else {
        return false;
    };
    let data = NSData::with_bytes(include_bytes!("../../../../Resources/AppIcon.png"));
    let Some(icon) = NSImage::initWithData(NSImage::alloc(), &data) else {
        return false;
    };
    let app = NSApplication::sharedApplication(main);
    // GPUI can launch outside an app bundle. Give the running application the same
    // icon even when Launch Services has no bundle icon or has cached an old one.
    unsafe { app.setApplicationIconImage(Some(&icon)) };
    if !verify {
        return true;
    }
    // AppKit can resample the icon for the display scale. Compare color samples
    // at the same relative positions, rather than object identity or encoded bytes.
    app.applicationIconImage()
        .and_then(|actual| colors(&actual))
        .zip(colors(&icon))
        .is_some_and(|(actual, expected)| {
            actual.iter().zip(expected).all(|(a, b)| (a - b).abs() < 0.06)
        })
}

fn colors(icon: &NSImage) -> Option<Vec<f64>> {
    let data = icon.TIFFRepresentation()?;
    let bitmap = NSBitmapImageRep::imageRepWithData(&data)?;
    let width = bitmap.pixelsWide();
    let height = bitmap.pixelsHigh();
    if width == 0 || height == 0 {
        return None;
    }
    let space = NSColorSpace::sRGBColorSpace();
    let mut channels = Vec::new();
    for (x, y) in [(1, 1), (7, 1), (4, 4), (1, 7), (7, 7)] {
        let color = bitmap.colorAtX_y(width * x / 8, height * y / 8)?.colorUsingColorSpace(&space)?;
        channels.extend([color.redComponent(), color.greenComponent(), color.blueComponent()]);
    }
    Some(channels)
}
