//! Congestion window that does not react to loss.
//!
//! Media rate is set by the delay-based controller in the sharing client, which steers the
//! encoder. quinn's loss-based window would stall frames behind it, so here the window is only a
//! safety cap on bytes in flight.

use quinn::congestion::{Controller, ControllerFactory};
use std::{any::Any, sync::Arc, time::Instant};

#[derive(Clone)]
pub struct Fixed(pub u64);

impl ControllerFactory for Fixed {
    fn build(self: Arc<Self>, _: Instant, _: u16) -> Box<dyn Controller> {
        Box::new((*self).clone())
    }
}

impl Controller for Fixed {
    fn on_congestion_event(&mut self, _: Instant, _: Instant, _: bool, _: u64) {}
    fn on_mtu_update(&mut self, _: u16) {}
    fn window(&self) -> u64 {
        self.0
    }
    fn initial_window(&self) -> u64 {
        self.0
    }
    fn clone_box(&self) -> Box<dyn Controller> {
        Box::new(self.clone())
    }
    fn into_any(self: Box<Self>) -> Box<dyn Any> {
        self
    }
}

/// QUIC settings shared by relay and clients. `max_mbps` sizes the in-flight cap for 400 ms RTT.
pub fn transport(max_mbps: u32) -> quinn::TransportConfig {
    let mut t = quinn::TransportConfig::default();
    let window = (max_mbps.max(10) as u64 * 1_000_000 / 8) * 2 / 5;
    t.congestion_controller_factory(Arc::new(Fixed(window)))
        .datagram_send_buffer_size(4 << 20)
        .datagram_receive_buffer_size(Some(4 << 20))
        .keep_alive_interval(Some(std::time::Duration::from_secs(4)))
        .max_idle_timeout(Some(std::time::Duration::from_secs(12).try_into().unwrap()))
        .max_concurrent_bidi_streams(64u32.into())
        .max_concurrent_uni_streams(16u32.into());
    t
}
