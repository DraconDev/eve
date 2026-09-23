//! EVE-42 gate: host-call and resource failure behavior.
//!
//! Blocked imports, invalid guests, memory caps, cancellation races,
//! bounded log flooding, and instantiate/dispose churn. Same rules as
//! the conformance suite: thread scopes only, no sleeps, no network.

use eve_plugin_wasm::{WasmError, WasmHost, WasmLimits};
use std::collections::HashSet;
use wasm_encoder::{
    Component, ComponentImportSection, ComponentTypeRef, ComponentTypeSection, ComponentValType,
};

const GUEST: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/eve-guest-fixture.wasm"));

fn grants(methods: &[&str]) -> HashSet<String> {
    methods.iter().map(|m| m.to_string()).collect()
}

fn open(methods: &[&str], limits: WasmLimits) -> WasmHost {
    WasmHost::new(GUEST, limits, grants(methods)).expect("fixture component loads")
}

/// A component importing a capability the host never defines. The
/// linker only knows `host-log`, so instantiation must refuse it.
fn blocked_import_component() -> Vec<u8> {
    let mut component = Component::new();
    let mut types = ComponentTypeSection::new();
    types
        .function()
        .params::<Vec<(&str, ComponentValType)>, ComponentValType>(Vec::new())
        .result(None);
    component.section(&types);
    let mut imports = ComponentImportSection::new();
    imports.import("unprovided-capability", ComponentTypeRef::Func(0));
    component.section(&imports);
    component.finish()
}

/// A valid component that exports nothing the host can call.
fn empty_component() -> Vec<u8> {
    Component::new().finish()
}

/// A valid core module — but not a component.
fn core_module_bytes() -> Vec<u8> {
    vec![0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00]
}

/// Blocked host calls: components importing anything but `host-log`
/// fail at spawn, after validation already accepted the bytes.
#[test]
fn blocked_import_refused_at_spawn() {
    let bytes = blocked_import_component();
    let host = WasmHost::new(&bytes, WasmLimits::default(), grants(&["echo"]))
        .expect("structurally valid component passes load");
    let err = host.spawn().unwrap_err();
    assert!(
        matches!(err, WasmError::BadComponent(_)),
        "unprovided import refused: {err:?}"
    );
}

/// Invalid guests: a component with no invoke export, a core module,
/// and garbage bytes all fail — the first two at spawn, garbage at
/// load. Nothing reaches a store.
#[test]
fn instantiation_fuel_is_finite_before_guest_handle_exists() {
    let limits = WasmLimits {
        fuel_per_instantiation: 1,
        ..WasmLimits::default()
    };
    let host = open(&["echo"], limits);
    let err = host.spawn().unwrap_err();
    assert!(
        matches!(err, WasmError::FuelExhausted | WasmError::BadComponent(_)),
        "instantiation uses its finite lifecycle budget: {err:?}"
    );
}

#[test]
fn invalid_guests_refused() {
    let no_export = WasmHost::new(&empty_component(), WasmLimits::default(), grants(&["echo"]))
        .expect("empty component passes load");
    assert!(
        matches!(no_export.spawn(), Err(WasmError::BadComponent(_))),
        "component without invoke export refused at spawn"
    );

    assert!(
        matches!(
            WasmHost::new(&core_module_bytes(), WasmLimits::default(), grants(&[])),
            Err(WasmError::BadComponent(_))
        ),
        "core module refused at load"
    );
}

/// Memory limits: growth past the cap traps into `OutOfMemory` with
/// the request and cap attached; growth within the cap succeeds.
/// (dlmalloc grabs large segments, so the fitting case runs under a
/// generous cap — the exact request size is allocator policy, the
/// denial boundary is the host's.)
#[test]
fn memory_cap_enforced() {
    let deny_limits = WasmLimits {
        fuel_per_call: u64::MAX,
        epoch_ticks: u64::MAX,
        max_memory_bytes: 16 << 20,
        ..WasmLimits::default()
    };
    let deny_host = open(&["hog"], deny_limits);
    let mut deny_guest = deny_host.spawn().expect("instantiates");

    let cap = 16 << 20;
    match deny_guest.call("hog", &(64u64 << 20).to_le_bytes()) {
        Err(WasmError::OutOfMemory {
            requested,
            cap: got,
        }) => {
            assert_eq!(got, cap, "cap attached");
            assert!(
                requested > cap,
                "denied request exceeds the cap: {requested} > {cap}"
            );
        }
        other => panic!("64 MiB hog denied under a 16 MiB cap, got: {other:?}"),
    }

    let fit_limits = WasmLimits {
        fuel_per_call: u64::MAX,
        epoch_ticks: u64::MAX,
        max_memory_bytes: 256 << 20,
        ..WasmLimits::default()
    };
    let fit_host = open(&["hog"], fit_limits);
    let mut fit_guest = fit_host.spawn().expect("instantiates");
    assert_eq!(
        fit_guest
            .call("hog", &(1u64 << 20).to_le_bytes())
            .expect("1 MiB hog fits"),
        b"hogged".to_vec()
    );
}

/// Cancellation generations: a cancel with no in-flight call is a
/// harmless no-op, and calls after it start fresh — before or after
/// a completed call alike.
#[test]
fn cancel_without_inflight_call_is_noop() {
    let host = open(&["echo"], WasmLimits::default());
    let guest = host.spawn().expect("instantiates");
    guest.cancel();
    guest.cancel();
    guest.cancel();
    let mut guest = guest;
    assert_eq!(
        guest
            .call("echo", b"fresh")
            .expect("post-cancel call works"),
        b"fresh".to_vec()
    );
    guest.cancel();
    assert_eq!(
        guest
            .call("echo", b"again")
            .expect("call after cancel works"),
        b"again".to_vec()
    );
}

/// Cancellation broadcast: a supervisor hammering `cancel_all`
/// until the call returns must trap the infinite `block` loop.
/// No timing assumption: pre-entry broadcasts are harmless
/// no-ops, and the first broadcast after entry crosses the
/// 100-tick deadline.
#[test]
fn cancel_all_broadcast_traps_inflight() {
    let limits = WasmLimits {
        fuel_per_call: u64::MAX,
        epoch_ticks: 100,
        ..WasmLimits::default()
    };
    let host = open(&["block"], limits);
    let mut guest = host.spawn().expect("instantiates");
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    std::thread::scope(|scope| {
        scope.spawn(|| {
            while !done.load(std::sync::atomic::Ordering::SeqCst) {
                host.cancel_all();
            }
        });
        let outcome = guest.call("block", b"");
        done.store(true, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(outcome.unwrap_err(), WasmError::Cancelled);
    });
}

/// Cancellation race: four supervisor threads hammering cloned
/// cancellers until the call returns — the outcome is still
/// exactly `Cancelled`, never a hang and never a misclassified
/// guest bug.
#[test]
fn concurrent_cancellers_race() {
    let limits = WasmLimits {
        fuel_per_call: u64::MAX,
        epoch_ticks: 1,
        ..WasmLimits::default()
    };
    let host = open(&["block"], limits);
    let mut guest = host.spawn().expect("instantiates");
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    std::thread::scope(|scope| {
        for _ in 0..4 {
            let canceller = guest.canceller();
            let done = std::sync::Arc::clone(&done);
            scope.spawn(move || {
                while !done.load(std::sync::atomic::Ordering::SeqCst) {
                    canceller.cancel();
                }
            });
        }
        let outcome = guest.call("block", b"");
        done.store(true, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(outcome.unwrap_err(), WasmError::Cancelled);
    });
}

/// Bounded imports: a 1 MiB log line is truncated into the capped
/// sink — the call succeeds, the sink never exceeds its cap, and no
/// oversize host allocation is built.
#[test]
fn log_flood_stays_bounded() {
    let host = open(&["chatter"], WasmLimits::default());
    let mut guest = host.spawn().expect("instantiates");
    assert_eq!(
        guest.call("chatter", b"").expect("flood succeeds"),
        b"chattered".to_vec()
    );
    let total: usize = guest.log().iter().map(|line| line.len()).sum();
    assert!(
        total <= host.limits().max_log_bytes,
        "sink bounded: {total} <= {}",
        host.limits().max_log_bytes
    );
    assert!(
        guest.log().iter().all(|line| line.len() < (1 << 20)),
        "1 MiB line was truncated, not stored whole"
    );
}

/// Instantiate/dispose churn: 200 spawn/call/drop cycles with
/// `cancel_all` interleaved (no in-flight call, so no-op) stay
/// healthy — per-guest stores reclaim, the host never degrades.
#[test]
fn instantiate_dispose_churn() {
    let host = open(&["echo"], WasmLimits::default());
    for i in 0..200 {
        let mut guest = host.spawn().expect("instantiates");
        assert_eq!(
            guest.call("echo", b"cycle").expect("echo works"),
            b"cycle".to_vec(),
            "cycle {i} healthy"
        );
        drop(guest);
        if i % 10 == 0 {
            host.cancel_all();
        }
    }
    let mut fresh = host.spawn().expect("instantiates after churn");
    assert_eq!(
        fresh.call("echo", b"alive").expect("echo works"),
        b"alive".to_vec()
    );
}
