//! Native adapters poll the borrowed descriptor and supply their own deadline timeout.
use axiom as _; // Link the runtime built by build.rs.
use std::ffi::{c_int, c_short, c_void};
use std::sync::Mutex;
use std::thread;
use std::time::Duration;

type Ptr = *mut c_void;
#[cfg(target_os = "linux")]
type Nfds = std::ffi::c_ulong;
#[cfg(not(target_os = "linux"))]
type Nfds = std::ffi::c_uint;

#[repr(C)]
struct PollFd {
    fd: c_int,
    events: c_short,
    revents: c_short,
}

unsafe extern "C" {
    fn poll(fds: *mut PollFd, count: Nfds, timeout_ms: c_int) -> c_int;
    fn ax_platform_timer_us() -> u64;
    fn axiom_cancel_new() -> Ptr;
    fn axiom_cancel_after(parent: Ptr, timeout_ms: u64) -> Ptr;
    fn axiom_cancel_trigger(scope: Ptr);
    fn axiom_cancel_drop(scope: Ptr);
    fn axiom_cancel_watch(scope: Ptr) -> Ptr;
    fn axiom_cancel_fd(watch: Ptr) -> c_int;
    fn axiom_cancel_remaining_ms(scope: Ptr) -> c_int;
    fn axiom_cancel_unwatch(watch: Ptr);
}

const POLLIN: c_short = 1;
const POLLNVAL: c_short = 0x20;
// Prevent another test from reusing a descriptor during the unwatch check.
static WATCHES: Mutex<()> = Mutex::new(());

fn events(fd: c_int, timeout_ms: c_int) -> c_short {
    assert!(fd >= 0 && timeout_ms >= 0);
    let mut pfd = PollFd {
        fd,
        events: POLLIN,
        revents: 0,
    };
    let n = unsafe { poll(&mut pfd, 1, timeout_ms) };
    assert!(n >= 0, "poll: {}", std::io::Error::last_os_error());
    pfd.revents
}

#[test]
fn parent_cancellation_wakes_retained_watches_and_late_registrations() {
    let _guard = WATCHES.lock().unwrap();
    unsafe {
        let parent = axiom_cancel_new();
        let child = axiom_cancel_after(parent, u64::MAX);
        assert!(!parent.is_null() && !child.is_null());
        assert_eq!(axiom_cancel_remaining_ms(child), -1);
        let first = axiom_cancel_watch(child);
        let middle = axiom_cancel_watch(child);
        let last = axiom_cancel_watch(child);
        assert!(!first.is_null() && !middle.is_null() && !last.is_null());
        axiom_cancel_drop(child);

        let released = axiom_cancel_fd(middle);
        axiom_cancel_unwatch(middle);
        assert_eq!(events(released, 0), POLLNVAL);
        let fd = axiom_cancel_fd(first);
        assert_eq!(events(fd, 0), 0);
        assert_eq!(events(axiom_cancel_fd(last), 0), 0);

        // The parent outlives the trigger thread. Bound the wait even if wakeup breaks.
        let address = parent.expose_provenance();
        thread::scope(|threads| {
            threads.spawn(move || {
                thread::sleep(Duration::from_millis(10));
                axiom_cancel_trigger(std::ptr::with_exposed_provenance_mut(address));
            });
            assert_eq!(events(fd, 5000), POLLIN);
        });
        assert_eq!(events(fd, 0), POLLIN);
        axiom_cancel_unwatch(first);
        assert_eq!(events(axiom_cancel_fd(last), 0), POLLIN);
        axiom_cancel_unwatch(last);

        let late = axiom_cancel_watch(parent);
        assert!(!late.is_null());
        assert_eq!(axiom_cancel_remaining_ms(parent), 0);
        assert_eq!(events(axiom_cancel_fd(late), 0), POLLIN);
        axiom_cancel_unwatch(late);
        axiom_cancel_drop(parent);
    }
}

#[test]
fn inherited_deadline_rounds_up_and_expires_without_signalling_the_fd() {
    let _guard = WATCHES.lock().unwrap();
    unsafe {
        let root = axiom_cancel_new();
        let start = ax_platform_timer_us();
        let parent = axiom_cancel_after(root, 40);
        let created = ax_platform_timer_us();
        let child = axiom_cancel_after(parent, u64::MAX);
        assert!(!root.is_null() && !parent.is_null() && !child.is_null());
        axiom_cancel_drop(parent);
        let watch = axiom_cancel_watch(child);
        assert!(!watch.is_null());

        // Bound both clock samples so scheduling delays cannot change the expected rounding.
        thread::sleep(Duration::from_micros(250));
        let before = ax_platform_timer_us();
        let left = axiom_cancel_remaining_ms(child);
        let end = ax_platform_timer_us();
        let min = 40_u64.saturating_sub((end - start) / 1000);
        let max = 40_u64.saturating_sub((before - created) / 1000);
        assert!((min..=max).contains(&(left as u64)), "{left} ms");

        let fd = axiom_cancel_fd(watch);
        assert_eq!(events(fd, left), 0);
        assert_eq!(axiom_cancel_remaining_ms(child), 0);
        assert_eq!(events(fd, 0), 0);
        assert_eq!(axiom_cancel_remaining_ms(root), -1);
        axiom_cancel_unwatch(watch);
        axiom_cancel_drop(child);
        axiom_cancel_drop(root);
    }
}

#[test]
fn finite_timeouts_saturate_and_parent_cancellation_overrides_them() {
    unsafe {
        let root = axiom_cancel_new();
        let long = axiom_cancel_after(root, u64::MAX - 1);
        let immediate = axiom_cancel_after(long, 0);
        assert!(!root.is_null() && !long.is_null() && !immediate.is_null());
        assert_eq!(axiom_cancel_remaining_ms(immediate), 0);
        assert_eq!(axiom_cancel_remaining_ms(long), c_int::MAX);
        axiom_cancel_trigger(root);
        assert_eq!(axiom_cancel_remaining_ms(long), 0);
        axiom_cancel_drop(immediate);
        axiom_cancel_drop(long);
        axiom_cancel_drop(root);
    }
}
