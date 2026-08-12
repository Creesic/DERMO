# DERMOflexray + FlexTeraRay

DERMOflexray consumes live FlexRay message-buffer records from the current
FlexTeraRay SPC560P50 capture firmware. The USB-UART link runs at 921600 baud;
the data displayed in DERMO is the received FlexRay slot traffic, not generic
UART telemetry.

## Safety boundary

Live hardware access is receive-only. The Rust serial backend contains no write
path and rejects every `send` request before any bytes reach the COM port. It
also has no PORST command. Transmission and DME emulation remain separate future
work after passive capture has been validated on the car.

The board firmware independently keeps both TJA1080A transmitters isolated:
TXEN is inactive and TXD is high-impedance.

## Current board record

The application emits one fixed 36-byte record per captured message-buffer
snapshot:

| UART bytes | Meaning |
| --- | --- |
| 0-1 | `55 AA` synchronization |
| 2 | Record command `20` |
| 3-4 | FlexRay slot ID, little-endian |
| 5 | Channel (`0` = A, `1` = B) |
| 6 | Cycle counter |
| 7 | Payload length in 16-bit words |
| 8-9 | Header CRC-11 |
| 10-11 | Controller header flags |
| 12-13 | Slot status |
| 14 | Reserved |
| 15-30 | Up to eight payload words |
| 31-34 | Reserved |
| 35 | Additive checksum over bytes 2-34 |

Reserved board-diagnostic slot IDs `0x7F5` through `0x7FF` are validated by
the stream parser but are not inserted into the FlexRay message timeline.
For bus records, DERMO validates HCRC by inferring the sync/startup bits and
calculates the channel-dependent 24-bit FCRC. The Rigol slot-`0x03D` reference
(`HCRC 0x683`, `FCRC 0xF55272`) is covered by a Rust regression test.

## Hardware

- FlexTeraRay application firmware from this repository
- Channel A receiver: TJA1080A `2U1`
- Optional raw-edge diagnostic jumper: `2U1` pin 7 through 330 ohms to `1P1:C12`
- A common ground between the board and target
- The COM port assigned to the FlexTeraRay board (do not hardcode a stale port)

## Usage

```text
cd DERMOflexray
cargo run
```

Open **Hardware Manager**, refresh the interfaces, choose the FlexTeraRay COM
port, leave the UART rate at 921600, and connect. Real bus records appear using
the canonical identity `(bus << 24) | (channel << 16) | slot_id`.

## Offline CSV

Existing FlexRay CSV ingestion remains available. The standard layout is:

```text
timestamp,bus,id,data
0.0,0,61,00 00 00 00 00 00 00 00
```

Optional `slot`/`slot_id` and `channel`/`ch` columns override ID-derived values.
Rigol-style captures and the DSView decoder remain reference evidence in the
parent FlexTeraRay repository.
