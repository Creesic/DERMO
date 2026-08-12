pub mod flexray_interface;
pub mod flextera_protocol;
pub mod serial_flextera;
pub mod mock_flexray;
pub mod flexray_manager;
pub mod flexray_collection;

pub use flexray_interface::FlexRayInterface;
pub use serial_flextera::SerialFlexteraInterface;
pub use mock_flexray::MockFlexRayInterface;
pub use flexray_manager::{
    FlexRayManager, ManagerMessage, ConnectionStatus, ManagerStats,
};
pub use flexray_collection::{FlexRayManagerCollection, ManagedInterface, InterfaceStats};
