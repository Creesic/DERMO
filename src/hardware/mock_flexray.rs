use async_trait::async_trait;
use crate::core::{FrChannel, FrMessage};
use crate::hardware::flexray_interface::{FlexRayConfig, FlexRayInterface, FlexRayStatus, FrResult};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

pub struct MockFlexRayInterface {
    name: String,
    status: FlexRayStatus,
    rx_buffer: VecDeque<FrMessage>,
    bus_id: u8,
    last_tick: Instant,
    counter: u16,
}

impl MockFlexRayInterface {
    pub fn new(name: &str) -> Self {
        Self::new_with_bus(name, 0)
    }

    pub fn new_with_bus(name: &str, bus_id: u8) -> Self {
        Self {
            name: name.to_string(),
            status: FlexRayStatus::Disconnected,
            rx_buffer: VecDeque::new(),
            bus_id,
            last_tick: Instant::now(),
            counter: 0,
        }
    }

    fn generate(&mut self) {
        self.counter = self.counter.wrapping_add(1);
        let words = [
            self.counter,
            self.counter.wrapping_add(100),
            0x1234,
            0x5678,
            0,
            0,
            0,
            0,
        ];
        self.rx_buffer.push_back(FrMessage::from_flexray_rx(
            self.bus_id,
            FrChannel::A,
            4,
            0,
            &words,
        ));
    }
}

#[async_trait]
impl FlexRayInterface for MockFlexRayInterface {
    fn name(&self) -> &str {
        &self.name
    }

    fn status(&self) -> FlexRayStatus {
        self.status
    }

    async fn connect(&mut self, _config: FlexRayConfig) -> FrResult<()> {
        self.status = FlexRayStatus::Connected;
        Ok(())
    }

    async fn disconnect(&mut self) -> FrResult<()> {
        self.status = FlexRayStatus::Disconnected;
        Ok(())
    }

    async fn send(&mut self, _message: &FrMessage) -> FrResult<()> {
        Ok(())
    }

    async fn receive(&mut self) -> FrResult<Option<FrMessage>> {
        if self.status != FlexRayStatus::Connected {
            return Ok(None);
        }
        if self.last_tick.elapsed() >= Duration::from_millis(10) {
            self.last_tick = Instant::now();
            self.generate();
        }
        Ok(self.rx_buffer.pop_front())
    }

    fn rx_buffer_size(&self) -> usize {
        self.rx_buffer.len()
    }

    fn clear_rx_buffer(&mut self) {
        self.rx_buffer.clear();
    }
}
