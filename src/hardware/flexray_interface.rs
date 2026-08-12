use crate::core::FrMessage;
use async_trait::async_trait;
use std::error::Error;
use std::future::Future;
use std::pin::Pin;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
pub type FrResult<T> = Result<T, Box<dyn Error + Send + Sync>>;

#[derive(Debug, Clone)]
pub struct FlexRayConfig {
    /// UART rate of the current FlexTeraRay capture application.
    pub baud_rate: u32,
}

impl Default for FlexRayConfig {
    fn default() -> Self {
        Self {
            baud_rate: crate::hardware::flextera_protocol::CURRENT_APP_BAUD,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FlexRayStatus {
    Disconnected,
    Connecting,
    Connected,
    Error,
}

#[async_trait]
pub trait FlexRayInterface: Send {
    fn name(&self) -> &str;
    fn status(&self) -> FlexRayStatus;
    async fn connect(&mut self, config: FlexRayConfig) -> FrResult<()>;
    async fn disconnect(&mut self) -> FrResult<()>;
    async fn send(&mut self, message: &FrMessage) -> FrResult<()>;
    async fn receive(&mut self) -> FrResult<Option<FrMessage>>;
    fn rx_buffer_size(&self) -> usize;
    fn clear_rx_buffer(&mut self);
    fn list_interfaces() -> Vec<String>
    where
        Self: Sized,
    {
        Vec::new()
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum InterfaceType {
    Serial,
    Virtual,
}

#[derive(Debug, Clone)]
pub struct InterfaceInfo {
    pub name: String,
    pub interface_type: InterfaceType,
    pub description: Option<String>,
    pub available: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn current_capture_firmware_baud_is_the_default() {
        assert_eq!(FlexRayConfig::default().baud_rate, 921_600);
    }
}
