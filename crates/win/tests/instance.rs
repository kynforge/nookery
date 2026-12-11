//! One copy at a time: the lock, asking a running copy to show itself, and closing it.
//! Each test uses its own name, so tests running together don't meet.

use nookery_win::instance::{self, Instance};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn unique(test: &str) -> String {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    format!(
        "Nookery.Test.{test}.{}.{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

const WAIT: Duration = Duration::from_secs(5);

#[test]
fn a_second_acquire_returns_none_and_asks_the_first_to_show() {
    let name = unique("show");
    let (shown, was_shown) = mpsc::channel();
    let first = Instance::acquire(&name, move || shown.send(()).unwrap(), || {})
        .unwrap()
        .expect("the first copy gets the lock");

    let second = Instance::acquire(&name, || panic!("not the first"), || {}).unwrap();

    assert!(second.is_none());
    was_shown
        .recv_timeout(WAIT)
        .expect("the first was asked to show itself");
    drop(first);
}

#[test]
fn the_lock_is_free_again_once_the_holder_drops() {
    let name = unique("again");
    let first = Instance::acquire(&name, || {}, || {}).unwrap().unwrap();
    drop(first);

    assert!(Instance::acquire(&name, || {}, || {}).unwrap().is_some());
}

#[test]
fn close_running_asks_the_running_copy_to_exit_then_holds_the_lock() {
    let name = unique("close");
    // The running copy closes when asked: its on_exit drops it, as the app's exit does.
    let slot: Arc<Mutex<Option<Instance>>> = Arc::default();
    let in_exit = slot.clone();
    let (exited, did_exit) = mpsc::channel();
    let running = Instance::acquire(
        &name,
        || {},
        move || {
            exited.send(()).unwrap();
            in_exit.lock().unwrap().take();
        },
    )
    .unwrap()
    .unwrap();
    *slot.lock().unwrap() = Some(running);

    let guard = instance::close_running(&name, WAIT).unwrap();

    assert!(guard.is_some());
    did_exit.recv_timeout(WAIT).expect("on_exit fired");
    // While the guard is held, no copy can start.
    assert!(Instance::acquire(&name, || {}, || {}).unwrap().is_none());
    drop(guard);
    assert!(Instance::acquire(&name, || {}, || {}).unwrap().is_some());
}

#[test]
fn close_running_with_nothing_running_gets_the_lock_at_once() {
    let name = unique("none");
    let started = Instant::now();

    let guard = instance::close_running(&name, WAIT).unwrap();

    assert!(guard.is_some());
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[test]
fn close_running_times_out_when_the_copy_never_closes() {
    let name = unique("stuck");
    let (exited, did_exit) = mpsc::channel();
    let running = Instance::acquire(&name, || {}, move || exited.send(()).unwrap())
        .unwrap()
        .unwrap();
    let started = Instant::now();

    let guard = instance::close_running(&name, Duration::from_millis(300)).unwrap();

    assert!(guard.is_none());
    // Windows' waits can end a tick early (timer resolution is about 15.6 ms).
    assert!(started.elapsed() >= Duration::from_millis(280));
    did_exit.recv_timeout(WAIT).expect("it was asked to exit");
    drop(running);
}

#[test]
fn an_abandoned_lock_counts_as_free() {
    let name = unique("abandoned");
    // A thread takes the lock and ends without releasing it.
    let n = name.clone();
    std::thread::spawn(move || {
        let guard = instance::close_running(&n, WAIT).unwrap().unwrap();
        std::mem::forget(guard);
    })
    .join()
    .unwrap();

    let guard = instance::close_running(&name, WAIT).unwrap();
    assert!(guard.is_some());
    drop(guard);

    let n = name.clone();
    std::thread::spawn(move || {
        std::mem::forget(instance::close_running(&n, WAIT).unwrap().unwrap());
    })
    .join()
    .unwrap();
    assert!(Instance::acquire(&name, || {}, || {}).unwrap().is_some());
}

#[test]
fn sandbox_names_differ_by_sandbox_and_are_stable() {
    let a = instance::sandbox_name(std::path::Path::new(r"C:\temp\one"));
    let b = instance::sandbox_name(std::path::Path::new(r"C:\temp\two"));
    assert!(a.starts_with("Nookery.Sandbox."));
    assert_ne!(a, b);
    assert_eq!(
        a,
        instance::sandbox_name(std::path::Path::new(r"c:\TEMP\one"))
    );
}

#[test]
fn sandbox_names_ignore_a_trailing_separator() {
    let plain = instance::sandbox_name(std::path::Path::new(r"C:\sb"));
    assert_eq!(
        plain,
        instance::sandbox_name(std::path::Path::new(r"C:\sb\"))
    );
    assert_eq!(
        plain,
        instance::sandbox_name(std::path::Path::new("C:/sb/"))
    );
}

#[test]
fn a_panicking_callback_keeps_the_lock() {
    let name = unique("panic");
    let (shown, was_shown) = mpsc::channel();
    let first = Instance::acquire(
        &name,
        move || {
            shown.send(()).unwrap();
            panic!("a callback that fails");
        },
        || {},
    )
    .unwrap()
    .unwrap();

    assert!(Instance::acquire(&name, || {}, || {}).unwrap().is_none());
    was_shown.recv_timeout(WAIT).unwrap();
    // Still held after the panic: another start is refused and the release times out.
    assert!(Instance::acquire(&name, || {}, || {}).unwrap().is_none());
    assert!(
        instance::close_running(&name, Duration::from_millis(200))
            .unwrap()
            .is_none()
    );
    drop(first);
    assert!(Instance::acquire(&name, || {}, || {}).unwrap().is_some());
}

#[test]
fn is_running_sees_a_holder_and_nothing_else() {
    let name = unique("running");
    assert!(!instance::is_running(&name));
    let held = Instance::acquire(&name, || {}, || {}).unwrap().unwrap();
    assert!(instance::is_running(&name));
    // Asking doesn't take the lock from the holder or ask it to do anything.
    assert!(instance::is_running(&name));
    drop(held);
    assert!(!instance::is_running(&name));
    // ... and asking leaves the lock free for the next copy.
    let again = Instance::acquire(&name, || {}, || {}).unwrap();
    assert!(again.is_some());
}
