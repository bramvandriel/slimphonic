use super::test_source::{self, BARS};
use super::{decode, Camera, Failure, Picture, State};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const PATIENCE: Duration = Duration::from_secs(5);

/// A `wake` and the receiver that hears it.
fn waker() -> (impl Fn() + Send + 'static, mpsc::Receiver<()>) {
    let (tx, rx) = mpsc::channel();
    let wake = move || {
        let _ = tx.send(());
    };
    (wake, rx)
}

fn pixel(picture: &Picture, x: u32) -> [u8; 4] {
    let at = x as usize * 4;
    picture.rgba[at..at + 4].try_into().unwrap()
}

#[test]
fn the_test_camera_gives_rising_numbers_and_moving_bars() {
    let (wake, woken) = waker();
    let camera = test_source::bars(wake);
    let mut last = 0;
    for _ in 0..3 {
        woken.recv_timeout(PATIENCE).unwrap();
        let picture = camera.latest().unwrap();
        assert!(picture.number > last, "{} after {last}", picture.number);
        last = picture.number;
        let shift = picture.number as usize - 1;
        for quarter in 0..4 {
            let x = quarter as u32 * picture.width / 4;
            assert_eq!(pixel(&picture, x), BARS[(quarter + shift) % 4]);
        }
        assert_eq!(picture.rgba.len(), 640 * 480 * 4);
    }
    assert_eq!(camera.state(), State::Running);
}

/// The process exit needs no test of its own: the thread is never joined, and this test
/// binary ends with the hung one still parked.
#[test]
fn a_camera_that_never_delivers_holds_up_neither_the_picture_nor_the_drop() {
    let start = Instant::now();
    let camera = test_source::never(|| {});
    assert!(camera.latest().is_none());
    assert_eq!(camera.state(), State::Starting);
    drop(camera);
    assert!(start.elapsed() < Duration::from_millis(50));
}

#[test]
fn dropping_a_camera_closes_it() {
    let (wake, woken) = waker();
    let (camera, closed) = test_source::failing(usize::MAX, Failure::Busy, wake);
    woken.recv_timeout(PATIENCE).unwrap();
    drop(camera);
    closed.recv_timeout(PATIENCE).unwrap();
}

#[test]
fn a_camera_that_fails_says_why_and_shows_no_picture() {
    for (after, why) in [
        (0, Failure::NoSuchCamera),
        (0, Failure::Busy),
        (0, Failure::Refused),
        (2, Failure::Unplugged),
    ] {
        let (wake, woken) = waker();
        let (camera, _closed) = test_source::failing(after, why.clone(), wake);
        // The last wake is the failure's: the thread ends and drops the sender.
        while woken.recv_timeout(PATIENCE).is_ok() {}
        assert_eq!(camera.state(), State::Failed(why));
        assert!(camera.latest().is_none());
    }
}

#[test]
fn a_panic_in_a_backend_is_a_failure() {
    let (wake, woken) = waker();
    let camera = Camera::start(
        |_| -> Result<NoSource, Failure> { panic!("a driver bug") },
        wake,
    );
    woken.recv_timeout(PATIENCE).unwrap();
    assert!(matches!(camera.state(), State::Failed(Failure::Broken(_))));
}

struct NoSource;

impl super::Source for NoSource {
    fn read(&mut self) -> Result<Option<Picture>, Failure> {
        Ok(None)
    }
}

/// A device that can be opened once at a time.
struct OneAtATime;

static DEVICE_OPEN: AtomicBool = AtomicBool::new(false);

impl super::Source for OneAtATime {
    fn read(&mut self) -> Result<Option<Picture>, Failure> {
        std::thread::sleep(Duration::from_millis(100));
        Ok(Some(Picture::new(1, 1, vec![0; 4])))
    }
}

impl Drop for OneAtATime {
    fn drop(&mut self) {
        DEVICE_OPEN.store(false, Ordering::SeqCst);
    }
}

#[test]
fn a_camera_reopened_at_once_waits_for_the_first_to_close() {
    let open = || match DEVICE_OPEN.swap(true, Ordering::SeqCst) {
        true => Err(Failure::Busy),
        false => Ok(OneAtATime),
    };
    let (wake, woken) = waker();
    let first = Camera::exclusive(open, wake);
    woken.recv_timeout(PATIENCE).unwrap();
    drop(first);
    let (wake, woken) = waker();
    let second = Camera::exclusive(open, wake);
    woken.recv_timeout(PATIENCE).unwrap();
    assert_eq!(second.state(), State::Running);
}

/// Red, black and white in studio-range BT.601.
#[test]
fn yuyv_converts_to_the_known_colours() {
    let red = [255, 0, 0, 255];
    let black = [0, 0, 0, 255];
    let white = [255, 255, 255, 255];
    // Two rows, each one pair, with two bytes of padding.
    let data = [81, 90, 81, 240, 9, 9, 16, 128, 235, 128];
    let picture = decode::yuyv(2, 2, 6, &data).unwrap();
    assert_eq!(picture.rgba, [red, red, black, white].concat());
}

/// A JPEG of one colour, with or without its Huffman tables (as cameras send it).
fn jpeg(tables: bool) -> Vec<u8> {
    let image = image::RgbImage::from_pixel(16, 8, image::Rgb([200, 40, 90]));
    let mut data = Vec::new();
    image
        .write_to(
            &mut std::io::Cursor::new(&mut data),
            image::ImageFormat::Jpeg,
        )
        .unwrap();
    if !tables {
        while let Some(at) = data.windows(2).position(|w| w == [0xFF, 0xC4]) {
            let length = usize::from(u16::from_be_bytes([data[at + 2], data[at + 3]]));
            data.drain(at..at + 2 + length);
        }
    }
    data
}

#[test]
fn motion_jpeg_decodes_with_and_without_its_tables() {
    for tables in [true, false] {
        let picture = decode::mjpeg(&jpeg(tables)).expect("decodes");
        assert_eq!((picture.width, picture.height), (16, 8));
        for (got, want) in pixel(&picture, 3).iter().zip([200u8, 40, 90, 255]) {
            assert!(got.abs_diff(want) < 4, "tables {tables}: {got} for {want}");
        }
    }
}

#[test]
fn broken_data_and_lying_sizes_give_no_picture() {
    assert!(decode::mjpeg(&[]).is_none());
    assert!(decode::mjpeg(&[0xFF, 0xD8, 0xFF, 0x00, 1, 2, 3]).is_none());
    // A header claiming 65535 x 65535.
    let mut huge = jpeg(true);
    let at = huge.windows(2).position(|w| w == [0xFF, 0xC0]).unwrap();
    huge[at + 5..at + 9].fill(0xFF);
    assert!(decode::mjpeg(&huge).is_none());
    let data = [128; 32];
    for (width, height, stride) in [
        (0, 2, 0),
        (2, 0, 0),
        (64, 64, 0),
        (u32::MAX, 2, 0),
        (2, u32::MAX, 0),
        (2, 2, u32::MAX),
    ] {
        assert!(decode::yuyv(width, height, stride, &data).is_none());
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_webcam_with_several_nodes_is_listed_once() {
    use super::backend::{one_per_camera, Node};
    use super::CameraInfo;
    let node = |number, id: &str| Node {
        number,
        info: CameraInfo {
            id: id.into(),
            name: "Cam".into(),
        },
        format: linuxvideo::format::PixelFormat::YUYV,
    };
    let kept = one_per_camera(vec![node(2, "usb-1"), node(4, "usb-2"), node(0, "usb-1")]);
    let kept: Vec<_> = kept.iter().map(|n| n.number).collect();
    assert_eq!(kept, [0, 4]);
}

#[cfg(target_os = "linux")]
#[test]
fn the_systems_errors_are_told_apart() {
    use super::backend::failure;
    for (code, why) in [
        (libc::EBUSY, Failure::Busy),
        (libc::EACCES, Failure::Refused),
        (libc::ENODEV, Failure::Unplugged),
    ] {
        assert_eq!(failure(&std::io::Error::from_raw_os_error(code)), why);
    }
}
