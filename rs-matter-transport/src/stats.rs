//! Delivery statistics: one record for every reliable message, when the peer
//! acknowledges it or the sender gives up on it.
//!
//! Modified for zigbee-matter-rs: an application that wants per-peer figures
//! (how long acknowledgements take, how many retransmissions they need)
//! installs an observer with [`set_delivery_observer`]. Nothing is recorded,
//! and nothing is kept, without one.

use core::sync::atomic::{AtomicUsize, Ordering};

use crate::network::Address;
use crate::utils::timers::Duration;

/// The outcome of one reliable message.
#[derive(Debug, Clone)]
pub struct Delivery {
    /// The session's local fabric index; 0 outside a fabric (PASE, plaintext).
    pub fab_idx: u8,
    /// The peer's operational node ID, if the session has one.
    pub peer_node_id: Option<u64>,
    /// Where the message was sent.
    pub peer_addr: Address,
    /// From the first transmission until the acknowledgement, or until the
    /// sender gave up.
    pub elapsed: Duration,
    /// Retransmissions the message needed (0: the first transmission arrived).
    pub retransmissions: u16,
    /// Whether the peer acknowledged it.
    pub acknowledged: bool,
}

static OBSERVER: AtomicUsize = AtomicUsize::new(0);

/// Install `observer`, called for every reliable message's outcome, on the
/// transport's task: it must return quickly and must not block.
pub fn set_delivery_observer(observer: fn(&Delivery)) {
    OBSERVER.store(observer as usize, Ordering::Release);
}

pub(crate) fn observing() -> bool {
    OBSERVER.load(Ordering::Acquire) != 0
}

pub(crate) fn record(delivery: &Delivery) {
    let observer = OBSERVER.load(Ordering::Acquire);
    if observer != 0 {
        // SAFETY: the only non-zero values stored are `fn(&Delivery)` pointers.
        let observer: fn(&Delivery) = unsafe { core::mem::transmute(observer) };
        observer(delivery);
    }
}
