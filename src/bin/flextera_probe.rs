//! Read-only FlexTeraRay hardware smoke test.

use dermo::hardware::flexray_interface::{FlexRayConfig, FlexRayInterface};
use dermo::hardware::SerialFlexteraInterface;
use std::time::Duration;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let Some(port_name) = args.next() else {
        anyhow::bail!("usage: flextera_probe COMx [seconds]");
    };
    let seconds = args
        .next()
        .map(|value| value.parse::<u64>())
        .transpose()?
        .unwrap_or(5);

    let config = FlexRayConfig::default();
    println!(
        "Opening {port_name} at {} baud in receive-only mode for {seconds} seconds...",
        config.baud_rate
    );

    let mut interface = SerialFlexteraInterface::new(&port_name);
    interface
        .connect(config)
        .await
        .map_err(|error| anyhow::anyhow!(error.to_string()))?;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(seconds);
    let mut count = 0u64;
    while tokio::time::Instant::now() < deadline {
        if let Some(message) = interface
            .receive()
            .await
            .map_err(|error| anyhow::anyhow!(error.to_string()))?
        {
            count += 1;
            println!(
                "#{count} slot={} channel={:?} cycle={} words={} hcrc=0x{:03X} fcrc={} sync={} startup={} status=0x{:04X} data={}",
                message.slot_id,
                message.channel,
                message.cycle,
                message.payload_length_words,
                message.header_crc,
                message
                    .frame_crc
                    .map(|crc| format!("0x{crc:06X}"))
                    .unwrap_or_else(|| "invalid-hcrc".to_string()),
                message.sync,
                message.startup,
                message.slot_status,
                message.hex_data()
            );
        } else {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }

    let records_received = interface.records_received();
    let diagnostics_received = interface.diagnostics_received();
    interface
        .disconnect()
        .await
        .map_err(|error| anyhow::anyhow!(error.to_string()))?;
    println!(
        "Received {count} FlexRay bus frame(s); {diagnostics_received} diagnostic record(s); {records_received} total validated board record(s)."
    );
    Ok(())
}
