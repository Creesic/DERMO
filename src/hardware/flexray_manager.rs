use crate::core::FrMessage;
use crate::hardware::flexray_interface::{FlexRayConfig, FlexRayInterface, InterfaceType};
use crate::hardware::mock_flexray::MockFlexRayInterface;
use crate::hardware::serial_flextera::SerialFlexteraInterface;
use chrono::Utc;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use tokio::sync::{mpsc, Mutex};

const MAX_LIVE_MESSAGES: usize = 5000;

#[derive(Clone)]
pub struct ManagerMessage {
    pub message: FrMessage,
    pub timestamp: chrono::DateTime<Utc>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum ConnectionStatus {
    Disconnected,
    Connecting,
    Connected,
    Error,
}

#[derive(Default)]
pub struct ManagerStats {
    pub messages_received: AtomicU64,
    pub messages_sent: AtomicU64,
    pub errors: AtomicU64,
    pub start_time: Arc<Mutex<Option<chrono::DateTime<Utc>>>>,
}

pub struct FlexRayManager {
    status: Arc<Mutex<ConnectionStatus>>,
    messages: Arc<Mutex<VecDeque<ManagerMessage>>>,
    stats: Arc<ManagerStats>,
    stop_signal: Arc<AtomicBool>,
    tx_sender: Option<mpsc::Sender<FrMessage>>,
    interface_name: Arc<Mutex<Option<String>>>,
}

impl Default for FlexRayManager {
    fn default() -> Self {
        Self::new()
    }
}

impl FlexRayManager {
    pub fn new() -> Self {
        Self {
            status: Arc::new(Mutex::new(ConnectionStatus::Disconnected)),
            messages: Arc::new(Mutex::new(VecDeque::with_capacity(MAX_LIVE_MESSAGES))),
            stats: Arc::new(ManagerStats::default()),
            stop_signal: Arc::new(AtomicBool::new(false)),
            tx_sender: None,
            interface_name: Arc::new(Mutex::new(None)),
        }
    }

    pub async fn status(&self) -> ConnectionStatus {
        *self.status.lock().await
    }

    pub async fn interface_name(&self) -> Option<String> {
        self.interface_name.lock().await.clone()
    }

    pub async fn connect(
        &mut self,
        interface: &str,
        config: FlexRayConfig,
        interface_type: InterfaceType,
    ) -> Result<(), String> {
        self.connect_with_bus(interface, config, interface_type, 0)
            .await
    }

    pub async fn connect_with_bus(
        &mut self,
        interface: &str,
        config: FlexRayConfig,
        interface_type: InterfaceType,
        bus_id: u8,
    ) -> Result<(), String> {
        *self.status.lock().await = ConnectionStatus::Connecting;
        *self.interface_name.lock().await = Some(interface.to_string());
        self.messages.lock().await.clear();
        self.stats.messages_received.store(0, Ordering::SeqCst);
        self.stats.messages_sent.store(0, Ordering::SeqCst);
        self.stats.errors.store(0, Ordering::SeqCst);
        *self.stats.start_time.lock().await = Some(Utc::now());
        self.stop_signal.store(false, Ordering::SeqCst);

        let (tx_sender, tx_receiver) = mpsc::channel::<FrMessage>(100);
        let (rx_sender, rx_receiver) = mpsc::channel::<FrMessage>(1000);
        self.tx_sender = Some(tx_sender);

        let status = self.status.clone();
        let messages = self.messages.clone();
        let stats = self.stats.clone();
        let stop_signal = self.stop_signal.clone();
        let interface_str = interface.to_string();

        tokio::spawn(async move {
            let result = match interface_type {
                InterfaceType::Serial => {
                    Self::run_serial(
                        &interface_str,
                        config,
                        tx_receiver,
                        rx_sender,
                        status.clone(),
                        stats.clone(),
                        stop_signal.clone(),
                        bus_id,
                    )
                    .await
                }
                InterfaceType::Virtual => {
                    Self::run_mock(
                        &interface_str,
                        config,
                        tx_receiver,
                        rx_sender,
                        status.clone(),
                        stats.clone(),
                        stop_signal.clone(),
                        bus_id,
                    )
                    .await
                }
            };
            if let Err(e) = result {
                *status.lock().await = ConnectionStatus::Error;
                eprintln!("[FlexRay Manager] {}", e);
            }
        });

        let messages_clone = self.messages.clone();
        let stats_clone = self.stats.clone();
        tokio::spawn(async move {
            let mut rx_receiver = rx_receiver;
            while let Some(msg) = rx_receiver.recv().await {
                let manager_msg = ManagerMessage {
                    message: msg,
                    timestamp: Utc::now(),
                };
                let mut msgs = messages_clone.lock().await;
                if msgs.len() >= MAX_LIVE_MESSAGES {
                    msgs.pop_front();
                }
                msgs.push_back(manager_msg);
                stats_clone
                    .messages_received
                    .fetch_add(1, Ordering::SeqCst);
            }
        });

        Ok(())
    }

    async fn run_serial(
        interface: &str,
        config: FlexRayConfig,
        mut tx_receiver: mpsc::Receiver<FrMessage>,
        rx_sender: mpsc::Sender<FrMessage>,
        status: Arc<Mutex<ConnectionStatus>>,
        stats: Arc<ManagerStats>,
        stop_signal: Arc<AtomicBool>,
        bus_id: u8,
    ) -> Result<(), String> {
        let mut iface = SerialFlexteraInterface::new_with_bus(interface, bus_id);
        iface
            .connect(config)
            .await
            .map_err(|e| format!("Connect failed: {}", e))?;
        *status.lock().await = ConnectionStatus::Connected;
        tokio::time::sleep(tokio::time::Duration::from_millis(50)).await;

        loop {
            if stop_signal.load(Ordering::SeqCst) {
                break;
            }
            match iface.receive().await {
                Ok(Some(msg)) => {
                    if rx_sender.send(msg).await.is_err() {
                        break;
                    }
                }
                Ok(None) => {
                    tokio::time::sleep(tokio::time::Duration::from_millis(1)).await;
                }
                Err(e) => {
                    stats.errors.fetch_add(1, Ordering::SeqCst);
                    eprintln!("FlexTera receive error: {}", e);
                }
            }
            match tx_receiver.try_recv() {
                Ok(msg) => {
                    if let Err(e) = iface.send(&msg).await {
                        stats.errors.fetch_add(1, Ordering::SeqCst);
                        eprintln!("FlexTera send error: {}", e);
                    } else {
                        stats.messages_sent.fetch_add(1, Ordering::SeqCst);
                    }
                }
                Err(mpsc::error::TryRecvError::Empty) => {}
                Err(mpsc::error::TryRecvError::Disconnected) => break,
            }
        }
        let _ = iface.disconnect().await;
        *status.lock().await = ConnectionStatus::Disconnected;
        Ok(())
    }

    async fn run_mock(
        interface: &str,
        config: FlexRayConfig,
        mut tx_receiver: mpsc::Receiver<FrMessage>,
        rx_sender: mpsc::Sender<FrMessage>,
        status: Arc<Mutex<ConnectionStatus>>,
        stats: Arc<ManagerStats>,
        stop_signal: Arc<AtomicBool>,
        bus_id: u8,
    ) -> Result<(), String> {
        let mut iface = MockFlexRayInterface::new_with_bus(interface, bus_id);
        iface
            .connect(config)
            .await
            .map_err(|e| format!("Mock connect: {}", e))?;
        *status.lock().await = ConnectionStatus::Connected;

        loop {
            if stop_signal.load(Ordering::SeqCst) {
                break;
            }
            match iface.receive().await {
                Ok(Some(msg)) => {
                    if rx_sender.send(msg).await.is_err() {
                        break;
                    }
                }
                Ok(None) => {
                    tokio::time::sleep(tokio::time::Duration::from_millis(5)).await;
                }
                Err(e) => {
                    stats.errors.fetch_add(1, Ordering::SeqCst);
                    eprintln!("Mock receive: {}", e);
                }
            }
            if let Ok(msg) = tx_receiver.try_recv() {
                let _ = iface.send(&msg).await;
            }
        }
        let _ = iface.disconnect().await;
        *status.lock().await = ConnectionStatus::Disconnected;
        Ok(())
    }

    pub async fn disconnect(&mut self) {
        self.stop_signal.store(true, Ordering::SeqCst);
        self.tx_sender = None;
        *self.status.lock().await = ConnectionStatus::Disconnected;
        *self.interface_name.lock().await = None;
    }

    pub async fn send(&self, message: FrMessage) -> Result<(), String> {
        if let Some(sender) = &self.tx_sender {
            sender
                .send(message)
                .await
                .map_err(|e| format!("Send failed: {}", e))?;
        }
        Ok(())
    }

    pub async fn get_messages(&self) -> Vec<ManagerMessage> {
        std::mem::take(&mut *self.messages.lock().await)
            .into_iter()
            .collect()
    }

    pub async fn clear_messages(&self) {
        self.messages.lock().await.clear();
    }

    pub fn get_stats(&self) -> &ManagerStats {
        &self.stats
    }

    pub async fn message_count(&self) -> usize {
        self.messages.lock().await.len()
    }
}
