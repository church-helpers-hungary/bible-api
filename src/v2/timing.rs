//! Dev-only time accounting (V2_TIMING=on): wall time of the handler and the part of it spent
//! awaiting I/O (D1, Cache API). Locally workerd's clocks advance during computation, so
//! `total - io` approximates the Worker's CPU time. On Cloudflare the clocks only move across I/O,
//! so the header is meaningless there; the real number is `cpuTime` in `wrangler tail`.

use std::cell::Cell;
use std::future::Future;

thread_local! {
    static IO_MS: Cell<f64> = const { Cell::new(0.0) };
    static LAST: Cell<f64> = const { Cell::new(0.0) };
    static ROWS: Cell<(f64, u32)> = const { Cell::new((0.0, 0)) };
    static MARKS: std::cell::RefCell<Vec<(&'static str, f64)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Adds one D1 statement's `meta.rows_read`.
pub fn rows_read(n: f64) {
    ROWS.with(|c| {
        let (r, s) = c.get();
        c.set((r + n, s + 1));
    });
}

/// Records the compute time (wall time minus I/O wait) since the previous mark (or the request
/// start) under `label`.
pub fn mark(label: &'static str) {
    let t = now() - IO_MS.with(|c| c.get());
    let prev = LAST.with(|c| c.replace(t));
    MARKS.with(|m| m.borrow_mut().push((label, t - prev)));
}

/// Wall clock in ms (on Workers it advances across I/O only).
#[cfg(target_arch = "wasm32")]
pub fn now() -> f64 {
    js_sys::Date::now()
}

#[cfg(not(target_arch = "wasm32"))]
pub fn now() -> f64 {
    0.0
}

/// Start of a request: resets the I/O accumulator.
pub fn start() -> f64 {
    IO_MS.with(|c| c.set(0.0));
    MARKS.with(|m| m.borrow_mut().clear());
    ROWS.with(|c| c.set((0.0, 0)));
    OPEN.with(|c| c.set((0, 0.0)));
    let t = now();
    LAST.with(|c| c.set(t));
    t
}

thread_local! {
    /// open I/O waits and when the first of them started (overlapping waits count once)
    static OPEN: Cell<(u32, f64)> = const { Cell::new((0, 0.0)) };
}

/// Awaits an I/O future and adds its wall time to the accumulator. Concurrent waits (e.g. the
/// Qdrant batch and the sermon search) are counted once: the time at least one is open.
pub async fn io<F: Future>(f: F) -> F::Output {
    OPEN.with(|c| {
        let (n, t) = c.get();
        c.set((n + 1, if n == 0 { now() } else { t }));
    });
    let out = f.await;
    OPEN.with(|c| {
        let (n, t) = c.get();
        if n == 1 {
            IO_MS.with(|io| io.set(io.get() + now() - t));
        }
        c.set((n - 1, t));
    });
    out
}

/// `total=..;io=..;compute=..` in ms.
pub fn header(t0: f64) -> String {
    let total = now() - t0;
    let io = IO_MS.with(|c| c.get());
    let marks: String = MARKS.with(|m| {
        m.borrow()
            .iter()
            .map(|(l, d)| format!(";{l}={d:.0}"))
            .collect()
    });
    let (rows, stmts) = ROWS.with(|c| c.get());
    format!(
        "total={total:.0};io={io:.0};compute={:.0};d1_statements={stmts};d1_rows_read={rows:.0}{marks}",
        total - io
    )
}
