use crate::core::FrMessage;
use crate::hardware::flexray_interface::{FlexRayConfig, InterfaceType};
use crate::hardware::flexray_manager::{
    ConnectionStatus, FlexRayManager, ManagerMessage, ManagerStats,
};
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use tokio::sync::{Mutex, RwLock};

pub struct ManagedInterface {
    pub bus_id: u8,
    pub manager: FlexRayManager,
    pub interface_name: String,
    pub interface_type: InterfaceType,
}

#[derive(Clone)]
pub struct InterfaceStats {
    pub bus_id: u8,
    pub interface_name: String,
    pub status: ConnectionStatus,
    pub messages_received: u64,
    pub messages_sent: u64,
    pub errors: u64,
}

struct BusIdAllocator {
    available: BTreeSet<u8>,
    next_id: u8,
}

impl BusIdAllocator {
    fn new() -> Self {
        Self {
            available: BTreeSet::new(),
            next_id: 0,
        }
    }

    fn allocate(&mut self) -> u8 {
        if let Some(&id) = self.available.iter().next() {
            self.available.remove(&id);
            id
        } else {
            let id = self.next_id;
            self.next_id = id.wrapping_add(1);
            id
        }
    }

    fn free(&mut self, bus_id: u8) {
        self.available.insert(bus_id);
    }
}

pub struct FlexRayManagerCollection {
    interfaces: Arc<RwLock<HashMap<u8, ManagedInterface>>>,
    allocator: Arc<Mutex<BusIdAllocator>>,
}

impl FlexRayManagerCollection {
    pub fn new() -> Self {
        Self {
            interfaces: Arc::new(RwLock::new(HashMap::new())),
            allocator: Arc::new(Mutex::new(BusIdAllocator::new())),
        }
    }

    pub async fn has_interface(&self, interface: &str) -> bool {
        let interfaces = self.interfaces.read().await;
        interfaces.values().any(|m| m.interface_name == interface)
    }

    pub async fn connect(
        &self,
        interface: &str,
        config: FlexRayConfig,
        interface_type: InterfaceType,
    ) -> Result<u8, String> {
        if self.has_interface(interface).await {
            return Err(format!("Already connected to {}", interface));
        }
        let bus_id = self.allocator.lock().await.allocate();
        let mut manager = FlexRayManager::new();
        match manager
            .connect_with_bus(interface, config, interface_type, bus_id)
            .await
        {
            Ok(()) => {
                self.interfaces.write().await.insert(
                    bus_id,
                    ManagedInterface {
                        bus_id,
                        manager,
                        interface_name: interface.to_string(),
                        interface_type,
                    },
                );
                Ok(bus_id)
            }
            Err(e) => {
                self.allocator.lock().await.free(bus_id);
                Err(e)
            }
        }
    }

    pub async fn disconnect(&self, bus_id: u8) -> Result<(), String> {
        let mut interfaces = self.interfaces.write().await;
        if let Some(mut managed) = interfaces.remove(&bus_id) {
            managed.manager.disconnect().await;
            self.allocator.lock().await.free(bus_id);
            Ok(())
        } else {
            Err(format!("No interface with bus ID {}", bus_id))
        }
    }

    pub async fn disconnect_all(&self) {
        let mut interfaces = self.interfaces.write().await;
        let mut allocator = self.allocator.lock().await;
        for (bus_id, mut managed) in interfaces.drain() {
            let _ = managed.manager.disconnect().await;
            allocator.free(bus_id);
        }
    }

    pub async fn get_messages(&self) -> Vec<ManagerMessage> {
        let mut all_messages = Vec::new();
        let interfaces = self.interfaces.read().await;
        for (_, managed) in interfaces.iter() {
            all_messages.extend(managed.manager.get_messages().await);
        }
        all_messages.sort_by(|a, b| a.timestamp.cmp(&b.timestamp));
        all_messages
    }

    pub async fn list_interfaces(&self) -> Vec<(u8, String, ConnectionStatus)> {
        let interfaces = self.interfaces.read().await;
        let mut result = Vec::new();
        for (_, managed) in interfaces.iter() {
            let status = managed.manager.status().await;
            result.push((managed.bus_id, managed.interface_name.clone(), status));
        }
        result.sort_by_key(|(bus_id, _, _)| *bus_id);
        result
    }

    pub async fn get_stats(&self) -> Vec<InterfaceStats> {
        let interfaces = self.interfaces.read().await;
        let mut stats = Vec::new();
        for (_, managed) in interfaces.iter() {
            let status = managed.manager.status().await;
            let ms = managed.manager.get_stats();
            stats.push(InterfaceStats {
                bus_id: managed.bus_id,
                interface_name: managed.interface_name.clone(),
                status,
                messages_received: ms
                    .messages_received
                    .load(std::sync::atomic::Ordering::SeqCst),
                messages_sent: ms.messages_sent.load(std::sync::atomic::Ordering::SeqCst),
                errors: ms.errors.load(std::sync::atomic::Ordering::SeqCst),
            });
        }
        stats.sort_by_key(|s| s.bus_id);
        stats
    }

    pub async fn send_to_bus(&self, bus_id: u8, message: FrMessage) -> Result<(), String> {
        let interfaces = self.interfaces.read().await;
        if let Some(managed) = interfaces.get(&bus_id) {
            if managed.interface_type == InterfaceType::Serial {
                return Err(
                    "FlexTeraRay live hardware is receive-only; transmission is disabled"
                        .to_string(),
                );
            }
            managed.manager.send(message).await
        } else {
            Err(format!("No interface with bus ID {}", bus_id))
        }
    }

    pub async fn interface_count(&self) -> usize {
        self.interfaces.read().await.len()
    }

    pub async fn has_active_connection(&self) -> bool {
        let interfaces = self.interfaces.read().await;
        for (_, managed) in interfaces.iter() {
            if matches!(managed.manager.status().await, ConnectionStatus::Connected) {
                return true;
            }
        }
        false
    }
}

impl Default for FlexRayManagerCollection {
    fn default() -> Self {
        Self::new()
    }
}
