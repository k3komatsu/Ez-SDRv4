//! NX-6, RS-32: reporting a refused Action allocates nothing beyond what submitting an admitted one does.
//!
//! In its own test binary, because the counting allocator is global (as in the Kernel's `event_hotpath.rs`).

mod common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use common::{Harness, SCRIPT, at, prepared, refusal, script_step, stop_component};
use ezsdr_kernel::event::ActionId;
use ezsdr_kernel::module_api::{ExecutionClass, Executor};

static ALLOCS: AtomicUsize = AtomicUsize::new(0);
static COUNTING: AtomicBool = AtomicBool::new(false);

struct Counting;

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if COUNTING.load(Ordering::Relaxed) {
            ALLOCS.fetch_add(1, Ordering::Relaxed);
        }
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if COUNTING.load(Ordering::Relaxed) {
            ALLOCS.fetch_add(1, Ordering::Relaxed);
        }
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

const STEPS: usize = 20;

/// The allocations of `STEPS` steps, in each of which the component pushes one Action that the Run answers as `refused` says,
/// and how many refusals the component's row counted.
fn allocations(refused: bool) -> (usize, Option<u64>) {
    let h = Harness::with_rows(&[(0, "a")]);
    let mut executor = prepared(&h, ExecutionClass::HardwareInLoop, &["a"], &[]);
    // Everything the harness itself grows is sized before the window, so that only the Executor's own work is counted.
    SCRIPT.with(|s| s.borrow_mut().log.reserve(10_000));
    h.out.submitted.lock().unwrap().reserve(STEPS + 1);
    h.out.answers.lock().unwrap().reserve(STEPS + 1);
    for _ in 0..=STEPS {
        h.answer(if refused { Err(vec![refusal("ezsdr.update_class", "RS-52: not declared")]) } else { Ok(ActionId(1)) });
        script_step("a", vec![stop_component("a")], false);
    }
    // One step outside the window: the first of anything is not what is measured.
    executor.step(at(1)).unwrap();
    ALLOCS.store(0, Ordering::Relaxed);
    COUNTING.store(true, Ordering::Relaxed);
    for i in 0..STEPS {
        executor.step(at(10 * (i as i64 + 2))).unwrap();
    }
    COUNTING.store(false, Ordering::Relaxed);
    (ALLOCS.load(Ordering::Relaxed), h.refused_count(0, "a"))
}

#[test]
fn rs_32_reporting_a_refused_action_allocates_nothing() {
    let (admitted, none) = allocations(false);
    let (refused, counted) = allocations(true);
    assert_eq!(none, Some(0));
    assert_eq!(counted, Some(STEPS as u64 + 1), "every refusal was reported, the unmeasured one included");
    assert_eq!(refused, admitted, "a refusal allocates no more than an admitted Action does ({admitted} for {STEPS} steps)");
}
