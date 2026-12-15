// Frame rate of the WebKitGTK window. With direct DMA-BUF GTK 3 gets no presentation feedback and caps the window at 60 fps.
// So after each frame we fill in the presentation time and the refresh interval ourselves.
use gtk::gdk::{self, ffi, prelude::*};
use gtk::glib::translate::ToGlibPtr;
use gtk::prelude::*;

type Ask = unsafe extern "C" fn(*mut ffi::GdkFrameTimings) -> i64;

/// GTK has no setter for these fields and their order differs between versions. To find the offset, call the getter on a fake
/// record where every field holds its own index.
fn place(ask: Ask) -> Option<usize> {
    let mut made_up: [i64; 64] = std::array::from_fn(|n| 1000 + n as i64);
    // SAFETY: the getter reads one i64, the buffer is larger than the struct
    let n = unsafe { ask(made_up.as_mut_ptr().cast()) } - 1000;
    (1..16).contains(&n).then_some(n as usize)
}

/// Offsets of presentation_time and refresh_interval
fn places() -> Option<(usize, usize)> {
    Some((place(ffi::gdk_frame_timings_get_presentation_time)?, place(ffi::gdk_frame_timings_get_refresh_interval)?)).filter(|(a, b)| a != b)
}

/// mHz to microseconds per frame
fn every(rate: i32) -> Option<i64> {
    (20_000..=1_000_000).contains(&rate).then(|| 1_000_000_000 / i64::from(rate))
}

pub fn keep(window: &tauri::WebviewWindow) {
    let (Ok(window), Some((shown, between))) = (window.gtk_window(), places()) else { return };
    let start = move |window: &gtk::ApplicationWindow| {
        let Some((on, clock)) = window.window().and_then(|w| w.frame_clock().map(|c| (w, c))) else { return };
        clock.connect_after_paint(move |clock| {
            let rate = on.display().monitor_at_window(&on).map_or(0, |m: gdk::Monitor| m.refresh_rate());
            if let (Some(every), Some(now)) = (every(rate), clock.current_timings()) {
                if now.presentation_time().is_some() {
                    return; // GTK got it from the compositor
                }
                let record: *mut ffi::GdkFrameTimings = now.to_glib_none().0;
                // SAFETY: `now` keeps the record alive, the offsets were checked in place()
                unsafe {
                    record.cast::<i64>().add(shown).write(now.frame_time());
                    record.cast::<i64>().add(between).write(every);
                }
            }
        });
    };
    if window.is_realized() { start(&window) } else { window.connect_realize(start); }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rate_gives_its_interval() {
        assert_eq!(every(143_847), Some(6951));
        assert_eq!(every(60_000), Some(16_666));
        assert_eq!(every(0), None);
    }

    #[test]
    fn gtk_says_where_its_numbers_are() {
        let (shown, between) = places().unwrap();
        let mut record = [0i64; 64];
        (record[shown], record[between]) = (5, 6951);
        let t = record.as_mut_ptr().cast();
        // SAFETY: as in place()
        unsafe {
            assert_eq!((ffi::gdk_frame_timings_get_presentation_time(t), ffi::gdk_frame_timings_get_refresh_interval(t)), (5, 6951));
            assert_eq!(ffi::gdk_frame_timings_get_frame_time(t), 0);
        }
    }
}
