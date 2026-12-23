//! LV2 atom sequence encoding and decoding for MIDI 1.0 events.
//!
//! The LV2 event model exchanges `atom:Sequence` atoms on atom ports. This
//! module converts between that on-wire representation and hph's
//! `ProcessEvent` list. It deliberately contains no `lilv` calls so the layout
//! rules can be tested without a native LV2 installation.
//!
//! Timestamps use audio frames, the default unit for `LV2_Descriptor::run()`.
//! Every event body is padded to 64 bits as required by `atom.h`.

use hph_core::{HostError, HostResult, ProcessEvent};
use hph_lv2_sys::{
    Lv2Atom, Lv2AtomEvent, Lv2AtomSequence, LV2_MIDI_MSG_NOTE_OFF, LV2_MIDI_MSG_NOTE_ON,
    LV2_MIDI_MSG_SYSTEM_EXCLUSIVE,
};
use std::mem::size_of;

/// `sizeof(LV2_Atom)`.
const ATOM_HEADER_BYTES: usize = size_of::<Lv2Atom>();
/// `sizeof(LV2_Atom_Sequence)`: atom header plus sequence body.
const SEQUENCE_HEADER_BYTES: usize = size_of::<Lv2AtomSequence>();
/// `sizeof(LV2_Atom_Event)`: timestamp plus body atom header.
const EVENT_HEADER_BYTES: usize = size_of::<Lv2AtomEvent>();
/// Event bodies and following events are aligned to 64 bits.
const EVENT_ALIGNMENT: usize = 8;
/// `ProcessEvent::Midi1` carries at most one 3-byte MIDI 1.0 message.
const MAX_MIDI_BYTES: usize = 3;
/// `LV2_Atom_Sequence_Body::unit` value for audio-frame timestamps.
///
/// `LV2_Descriptor::run()` defines audio frames as the default time unit, and
/// the LV2 atom spec allows a unit of `0` for that default.
const FRAME_TIME_UNIT: u32 = 0;

/// Encode MIDI events addressed to `midi_port` as an `atom:Sequence`.
///
/// `midi_port` is the LV2 port index exposed by `note_ports()`.
/// The buffer must be at least [`SEQUENCE_HEADER_BYTES`] long and is written
/// from the start; any remaining tail is left untouched.
///
/// Returns the number of bytes occupied by the sequence.
#[cfg(test)]
pub(crate) fn write_sequence(
    buffer: &mut [u8],
    sequence_type: u32,
    midi_event_type: u32,
    midi_port: u16,
    frames: u32,
    events: &[ProcessEvent],
) -> HostResult<usize> {
    if buffer.len() < SEQUENCE_HEADER_BYTES {
        return Err(HostError::ProcessError(
            "LV2 atom sequence buffer is too small".into(),
        ));
    }

    put_u32(buffer, 0, 0);
    put_u32(buffer, 4, sequence_type);
    put_u32(buffer, 8, FRAME_TIME_UNIT);
    put_u32(buffer, 12, 0);

    let max_offset = frames.saturating_sub(1);
    let mut len = SEQUENCE_HEADER_BYTES;

    for event in events {
        let Some((sample_offset, data, data_len)) = midi_event(event, midi_port)? else {
            continue;
        };

        let event_size = EVENT_HEADER_BYTES
            .checked_add(padded_size(data_len).ok_or_else(|| {
                HostError::ProcessError("LV2 atom sequence event size overflowed".into())
            })?)
            .ok_or_else(|| {
                HostError::ProcessError("LV2 atom sequence event size overflowed".into())
            })?;
        let end = len
            .checked_add(event_size)
            .ok_or_else(|| HostError::ProcessError("LV2 atom sequence size overflowed".into()))?;
        if end > buffer.len() {
            return Err(HostError::ProcessError(
                "LV2 atom sequence buffer is too small for MIDI event".into(),
            ));
        }

        put_i64(buffer, len, i64::from(sample_offset.min(max_offset)));
        put_u32(buffer, len + 8, data_len as u32);
        put_u32(buffer, len + 12, midi_event_type);
        buffer[len + EVENT_HEADER_BYTES..len + EVENT_HEADER_BYTES + data_len]
            .copy_from_slice(&data[..data_len]);
        buffer[len + EVENT_HEADER_BYTES + data_len..end].fill(0);

        len = end;
    }

    let body_size = u32::try_from(len - ATOM_HEADER_BYTES)
        .map_err(|_| HostError::ProcessError("LV2 atom sequence is too large".into()))?;
    put_u32(buffer, 0, body_size);
    Ok(len)
}

/// Encode the MIDI events that fall inside a sub-block window as an
/// `atom:Sequence`.
///
/// Only events whose sample offset is in `[base_offset, base_offset + frames)`
/// are written, and their timestamps are rebased relative to `base_offset`.
/// This lets a process block be split at sample-accurate parameter changes
/// while keeping MIDI delivery ordered with them.
///
/// Offsets at or beyond the original block length (`block_frames`) are clamped
/// to the last frame, matching [`write_sequence`], so an end-of-block event is
/// still delivered by the final sub-block instead of being dropped.
#[allow(clippy::too_many_arguments)]
pub(crate) fn write_sequence_window(
    buffer: &mut [u8],
    sequence_type: u32,
    midi_event_type: u32,
    midi_port: u16,
    base_offset: u32,
    frames: u32,
    block_frames: u32,
    events: &[ProcessEvent],
) -> HostResult<usize> {
    if buffer.len() < SEQUENCE_HEADER_BYTES {
        return Err(HostError::ProcessError(
            "LV2 atom sequence buffer is too small".into(),
        ));
    }

    put_u32(buffer, 0, 0);
    put_u32(buffer, 4, sequence_type);
    put_u32(buffer, 8, FRAME_TIME_UNIT);
    put_u32(buffer, 12, 0);

    let window_end = base_offset.saturating_add(frames);
    let max_offset = frames.saturating_sub(1);
    let block_max = block_frames.saturating_sub(1);
    let mut len = SEQUENCE_HEADER_BYTES;

    for event in events {
        let Some((sample_offset, data, data_len)) = midi_event(event, midi_port)? else {
            continue;
        };
        let sample_offset = sample_offset.min(block_max);
        if sample_offset < base_offset || sample_offset >= window_end {
            continue;
        }
        let relative_offset = sample_offset - base_offset;

        let event_size = EVENT_HEADER_BYTES
            .checked_add(padded_size(data_len).ok_or_else(|| {
                HostError::ProcessError("LV2 atom sequence event size overflowed".into())
            })?)
            .ok_or_else(|| {
                HostError::ProcessError("LV2 atom sequence event size overflowed".into())
            })?;
        let end = len
            .checked_add(event_size)
            .ok_or_else(|| HostError::ProcessError("LV2 atom sequence size overflowed".into()))?;
        if end > buffer.len() {
            return Err(HostError::ProcessError(
                "LV2 atom sequence buffer is too small for MIDI event".into(),
            ));
        }

        put_i64(buffer, len, i64::from(relative_offset.min(max_offset)));
        put_u32(buffer, len + 8, data_len as u32);
        put_u32(buffer, len + 12, midi_event_type);
        buffer[len + EVENT_HEADER_BYTES..len + EVENT_HEADER_BYTES + data_len]
            .copy_from_slice(&data[..data_len]);
        buffer[len + EVENT_HEADER_BYTES + data_len..end].fill(0);

        len = end;
    }

    let body_size = u32::try_from(len - ATOM_HEADER_BYTES)
        .map_err(|_| HostError::ProcessError("LV2 atom sequence is too large".into()))?;
    put_u32(buffer, 0, body_size);
    Ok(len)
}

/// Type of the atom stored at the start of an LV2 port buffer.
pub(crate) fn atom_type(data: &[u8]) -> Option<u32> {
    read_u32(data, 4)
}

/// Prepare an output `atom:AtomPort` buffer before `LV2_Descriptor::run()`.
///
/// Per the LV2 Atom specification, the host must set `atom.size` to the
/// available payload capacity (`buffer.len() - sizeof(LV2_Atom)`) and
/// `atom.type` to `atom:Chunk` (or `0`) so plugins using `lv2_atom_forge` know
/// how many bytes they may write into the port buffer.
pub(crate) fn write_output_capacity(buffer: &mut [u8], chunk_type: u32) -> HostResult<()> {
    if buffer.len() < ATOM_HEADER_BYTES {
        return Err(HostError::ProcessError(
            "LV2 atom output buffer is too small".into(),
        ));
    }
    let capacity = u32::try_from(buffer.len() - ATOM_HEADER_BYTES)
        .map_err(|_| HostError::ProcessError("LV2 atom output buffer is too large".into()))?;
    put_u32(buffer, 0, capacity);
    put_u32(buffer, 4, chunk_type);
    Ok(())
}

/// Decode an `atom:Sequence` into MIDI events on `midi_port`.
///
/// Only events whose body type matches `midi_event_type` are considered.
/// Non-MIDI atoms, malformed MIDI messages, and system-exclusive messages are
/// skipped. Sequence-level layout errors are reported as `ProcessError`.
#[cfg(test)]
pub(crate) fn read_sequence(
    data: &[u8],
    sequence_type: u32,
    midi_event_type: u32,
    midi_port: u16,
    out: &mut Vec<ProcessEvent>,
) -> HostResult<()> {
    read_sequence_window(data, sequence_type, midi_event_type, 0, midi_port, 0, out)
}

/// Decode an `atom:Sequence` and add `base_offset` to every emitted timestamp.
///
/// Used when a process block was split into sub-blocks: the plugin reports
/// timestamps relative to the sub-block, and the host rebases them back to the
/// original block.
///
/// Per the LV2 Atom specification, `body.unit` may be either `0` (default) or
/// the URID of `atom:frameTime` (`frame_time_unit`).
pub(crate) fn read_sequence_window(
    data: &[u8],
    sequence_type: u32,
    midi_event_type: u32,
    frame_time_unit: u32,
    midi_port: u16,
    base_offset: u32,
    out: &mut Vec<ProcessEvent>,
) -> HostResult<()> {
    if data.len() < SEQUENCE_HEADER_BYTES {
        return Err(HostError::ProcessError(
            "LV2 atom sequence data is too small".into(),
        ));
    }

    let atom_size =
        usize::try_from(read_u32(data, 0).ok_or_else(|| {
            HostError::ProcessError("LV2 atom sequence is missing its size".into())
        })?)
        .map_err(|_| HostError::ProcessError("LV2 atom sequence size is invalid".into()))?;
    if read_u32(data, 4) != Some(sequence_type) {
        return Err(HostError::ProcessError(
            "LV2 atom sequence has an unexpected type".into(),
        ));
    }
    if atom_size < SEQUENCE_HEADER_BYTES - ATOM_HEADER_BYTES {
        return Err(HostError::ProcessError(
            "LV2 atom sequence size is invalid".into(),
        ));
    }
    let end = ATOM_HEADER_BYTES
        .checked_add(atom_size)
        .ok_or_else(|| HostError::ProcessError("LV2 atom sequence size overflowed".into()))?;
    if end > data.len() {
        return Err(HostError::ProcessError(
            "LV2 atom sequence extends past the buffer".into(),
        ));
    }

    let unit = read_u32(data, 8).ok_or_else(|| {
        HostError::ProcessError("LV2 atom sequence is missing its time unit".into())
    })?;
    let is_frame_time =
        unit == FRAME_TIME_UNIT || (frame_time_unit != 0 && unit == frame_time_unit);
    if !is_frame_time {
        return Err(HostError::Unsupported(format!(
            "LV2 atom sequence uses unsupported time unit URID {unit}; only audio frames (unit 0 or atom:frameTime) are supported"
        )));
    }

    let mut pos = SEQUENCE_HEADER_BYTES;
    while pos < end {
        if end - pos < EVENT_HEADER_BYTES {
            return Err(HostError::ProcessError(
                "LV2 atom sequence event is truncated".into(),
            ));
        }

        let sample_offset = read_i64(data, pos)
            .ok_or_else(|| {
                HostError::ProcessError("LV2 atom sequence event is missing its time".into())
            })?
            .clamp(0, i64::from(u32::MAX)) as u32;
        let body_size = usize::try_from(read_u32(data, pos + 8).ok_or_else(|| {
            HostError::ProcessError("LV2 atom sequence event is missing its size".into())
        })?)
        .map_err(|_| HostError::ProcessError("LV2 atom sequence event size is invalid".into()))?;
        let body_type = read_u32(data, pos + 12).ok_or_else(|| {
            HostError::ProcessError("LV2 atom sequence event is missing its type".into())
        })?;

        let event_size = EVENT_HEADER_BYTES
            .checked_add(padded_size(body_size).ok_or_else(|| {
                HostError::ProcessError("LV2 atom sequence event size overflowed".into())
            })?)
            .ok_or_else(|| {
                HostError::ProcessError("LV2 atom sequence event size overflowed".into())
            })?;
        let next = pos.checked_add(event_size).ok_or_else(|| {
            HostError::ProcessError("LV2 atom sequence event size overflowed".into())
        })?;
        if next > end {
            return Err(HostError::ProcessError(
                "LV2 atom sequence event extends past the sequence".into(),
            ));
        }

        if body_type == midi_event_type {
            let body_start = pos + EVENT_HEADER_BYTES;
            let body = data
                .get(body_start..body_start + body_size)
                .ok_or_else(|| {
                    HostError::ProcessError("LV2 atom sequence event body is truncated".into())
                })?;
            push_midi_event(
                body,
                sample_offset.saturating_add(base_offset),
                midi_port,
                out,
            );
        }

        pos = next;
    }

    Ok(())
}

/// Convert one hph event into MIDI bytes for `midi_port`.
fn midi_event(event: &ProcessEvent, midi_port: u16) -> HostResult<Option<(u32, [u8; 3], usize)>> {
    match *event {
        ProcessEvent::NoteOn {
            sample_offset,
            port_index,
            channel,
            key,
            velocity,
            ..
        } if port_index == midi_port => Ok(Some((
            sample_offset,
            note_message(LV2_MIDI_MSG_NOTE_ON, channel, key, velocity),
            MAX_MIDI_BYTES,
        ))),
        ProcessEvent::NoteOff {
            sample_offset,
            port_index,
            channel,
            key,
            velocity,
            ..
        } if port_index == midi_port => Ok(Some((
            sample_offset,
            note_message(LV2_MIDI_MSG_NOTE_OFF, channel, key, velocity),
            MAX_MIDI_BYTES,
        ))),
        ProcessEvent::Midi1 {
            sample_offset,
            port_index,
            data,
        } if port_index == midi_port => {
            if data[0] == LV2_MIDI_MSG_SYSTEM_EXCLUSIVE {
                return Err(HostError::Unsupported(
                    "LV2 MIDI system-exclusive messages are not supported".into(),
                ));
            }
            let data_len = midi_message_length(data[0]);
            if data_len == 0 {
                return Err(HostError::ProcessError(format!(
                    "Invalid MIDI status byte 0x{:02X}",
                    data[0]
                )));
            }
            Ok(Some((sample_offset, data, data_len)))
        }
        _ => Ok(None),
    }
}

fn note_message(status: u8, channel: i16, key: i16, velocity: f64) -> [u8; 3] {
    let channel = channel.clamp(0, 15) as u8;
    let key = key.clamp(0, 127) as u8;
    let velocity = (velocity.clamp(0.0, 1.0) * 127.0).round() as u8;
    [status | channel, key, velocity]
}

/// Number of bytes in a standard MIDI 1.0 message, or zero when the message is
/// invalid or variable length (system exclusive).
fn midi_message_length(status: u8) -> usize {
    match status & 0xF0 {
        0x80 | 0x90 | 0xA0 | 0xB0 | 0xE0 => 3,
        0xC0 | 0xD0 => 2,
        0xF0 => match status {
            0xF1 | 0xF3 => 2,
            0xF2 => 3,
            0xF6 | 0xF8..=0xFF => 1,
            _ => 0,
        },
        _ => 0,
    }
}

fn push_midi_event(body: &[u8], sample_offset: u32, midi_port: u16, out: &mut Vec<ProcessEvent>) {
    let Some(&status) = body.first() else {
        return;
    };
    if status < 0x80 {
        return;
    }

    let data_len = midi_message_length(status);
    if data_len == 0 || body.len() < data_len {
        return;
    }

    let mut data = [0u8; MAX_MIDI_BYTES];
    data[..data_len].copy_from_slice(&body[..data_len]);

    let channel = i16::from(status & 0x0F);
    let key = i16::from(data[1]);
    let velocity = f64::from(data[2]) / 127.0;

    match status & 0xF0 {
        0x90 if data_len == MAX_MIDI_BYTES && data[2] > 0 => {
            out.push(ProcessEvent::NoteOn {
                sample_offset,
                port_index: midi_port,
                channel,
                key,
                note_id: -1,
                velocity,
            });
        }
        0x80 | 0x90 if data_len == MAX_MIDI_BYTES => {
            out.push(ProcessEvent::NoteOff {
                sample_offset,
                port_index: midi_port,
                channel,
                key,
                note_id: -1,
                velocity,
            });
        }
        _ => out.push(ProcessEvent::Midi1 {
            sample_offset,
            port_index: midi_port,
            data,
        }),
    }
}

fn padded_size(size: usize) -> Option<usize> {
    size.checked_add(EVENT_ALIGNMENT - 1)
        .map(|value| value & !(EVENT_ALIGNMENT - 1))
}

fn read_u32(data: &[u8], offset: usize) -> Option<u32> {
    let bytes: [u8; 4] = data.get(offset..offset + 4)?.try_into().ok()?;
    Some(u32::from_ne_bytes(bytes))
}

fn read_i64(data: &[u8], offset: usize) -> Option<i64> {
    let bytes: [u8; 8] = data.get(offset..offset + 8)?.try_into().ok()?;
    Some(i64::from_ne_bytes(bytes))
}

fn put_u32(data: &mut [u8], offset: usize, value: u32) {
    data[offset..offset + 4].copy_from_slice(&value.to_ne_bytes());
}

fn put_i64(data: &mut [u8], offset: usize, value: i64) {
    data[offset..offset + 8].copy_from_slice(&value.to_ne_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEQUENCE_TYPE: u32 = 7;
    const MIDI_TYPE: u32 = 11;

    fn note_on(
        sample_offset: u32,
        port_index: u16,
        channel: i16,
        key: i16,
        velocity: f64,
    ) -> ProcessEvent {
        ProcessEvent::NoteOn {
            sample_offset,
            port_index,
            channel,
            key,
            note_id: -1,
            velocity,
        }
    }

    fn note_off(
        sample_offset: u32,
        port_index: u16,
        channel: i16,
        key: i16,
        velocity: f64,
    ) -> ProcessEvent {
        ProcessEvent::NoteOff {
            sample_offset,
            port_index,
            channel,
            key,
            note_id: -1,
            velocity,
        }
    }

    fn midi1(sample_offset: u32, port_index: u16, data: [u8; 3]) -> ProcessEvent {
        ProcessEvent::Midi1 {
            sample_offset,
            port_index,
            data,
        }
    }

    fn u32_at(data: &[u8], offset: usize) -> u32 {
        u32::from_ne_bytes(data[offset..offset + 4].try_into().unwrap())
    }

    fn i64_at(data: &[u8], offset: usize) -> i64 {
        i64::from_ne_bytes(data[offset..offset + 8].try_into().unwrap())
    }

    #[test]
    fn writes_empty_sequence_header() {
        let mut buffer = [0xAA; 64];
        let len = write_sequence(&mut buffer, SEQUENCE_TYPE, MIDI_TYPE, 0, 64, &[]).unwrap();

        assert_eq!(len, SEQUENCE_HEADER_BYTES);
        assert_eq!(u32_at(&buffer, 0), 8);
        assert_eq!(u32_at(&buffer, 4), SEQUENCE_TYPE);
        assert_eq!(u32_at(&buffer, 8), 0);
        assert_eq!(u32_at(&buffer, 12), 0);
        assert!(buffer[SEQUENCE_HEADER_BYTES..]
            .iter()
            .all(|&byte| byte == 0xAA));
    }

    #[test]
    fn writes_note_on_event() {
        let events = [note_on(5, 0, 3, 60, 1.0)];
        let mut buffer = [0; 64];
        let len = write_sequence(&mut buffer, SEQUENCE_TYPE, MIDI_TYPE, 0, 64, &events).unwrap();

        assert_eq!(len, SEQUENCE_HEADER_BYTES + 24);
        assert_eq!(u32_at(&buffer, 0), 32);
        assert_eq!(i64_at(&buffer, SEQUENCE_HEADER_BYTES), 5);
        assert_eq!(u32_at(&buffer, 24), 3);
        assert_eq!(u32_at(&buffer, 28), MIDI_TYPE);
        assert_eq!(&buffer[32..35], &[0x93, 60, 127]);
        assert_eq!(&buffer[35..40], &[0, 0, 0, 0, 0]);
    }

    #[test]
    fn writes_note_off_event() {
        let events = [note_off(0, 0, 1, 64, 0.25)];
        let mut buffer = [0; 64];
        write_sequence(&mut buffer, SEQUENCE_TYPE, MIDI_TYPE, 0, 64, &events).unwrap();

        assert_eq!(&buffer[32..35], &[0x81, 64, 32]);
    }

    #[test]
    fn writes_short_midi_message_without_trailing_data() {
        let events = [midi1(0, 0, [0xC2, 7, 99])];
        let mut buffer = [0; 64];
        let len = write_sequence(&mut buffer, SEQUENCE_TYPE, MIDI_TYPE, 0, 64, &events).unwrap();

        assert_eq!(len, SEQUENCE_HEADER_BYTES + 24);
        assert_eq!(u32_at(&buffer, 24), 2);
        assert_eq!(&buffer[32..34], &[0xC2, 7]);
        assert_eq!(&buffer[34..40], &[0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn filters_events_by_note_port_and_kind() {
        let events = [
            note_on(0, 0, 0, 60, 1.0),
            note_on(0, 1, 0, 61, 1.0),
            ProcessEvent::ParamValue {
                sample_offset: 0,
                param_id: 2,
                note_id: -1,
                port_index: -1,
                channel: -1,
                key: -1,
                value: 0.5,
            },
        ];
        let mut buffer = [0; 64];
        let len = write_sequence(&mut buffer, SEQUENCE_TYPE, MIDI_TYPE, 0, 64, &events).unwrap();

        assert_eq!(len, SEQUENCE_HEADER_BYTES + 24);
        assert_eq!(u32_at(&buffer, 0), 32);
    }

    #[test]
    fn clamps_sample_offset_to_block_length() {
        let events = [note_on(100, 0, 0, 60, 1.0)];
        let mut buffer = [0; 64];
        write_sequence(&mut buffer, SEQUENCE_TYPE, MIDI_TYPE, 0, 10, &events).unwrap();

        assert_eq!(i64_at(&buffer, SEQUENCE_HEADER_BYTES), 9);
    }

    #[test]
    fn rejects_sequence_buffer_that_is_too_small() {
        let mut buffer = [0; 16];
        let events = [note_on(0, 0, 0, 60, 1.0)];
        assert!(write_sequence(&mut buffer, SEQUENCE_TYPE, MIDI_TYPE, 0, 64, &events).is_err());
    }

    #[test]
    fn rejects_system_exclusive_events() {
        let events = [midi1(0, 0, [0xF0, 0x7D, 0x00])];
        let mut buffer = [0; 64];
        let err = write_sequence(&mut buffer, SEQUENCE_TYPE, MIDI_TYPE, 0, 64, &events)
            .expect_err("system exclusive should be rejected");
        assert!(matches!(err, HostError::Unsupported(_)));
    }

    #[test]
    fn rejects_invalid_midi_status() {
        let events = [midi1(0, 0, [0x20, 0x00, 0x00])];
        let mut buffer = [0; 64];
        let err = write_sequence(&mut buffer, SEQUENCE_TYPE, MIDI_TYPE, 0, 64, &events)
            .expect_err("invalid status should be rejected");
        assert!(matches!(err, HostError::ProcessError(_)));
    }

    #[test]
    fn reads_empty_sequence_and_ignores_tail() {
        let mut buffer = [0xAA; 64];
        let len = write_sequence(&mut buffer, SEQUENCE_TYPE, MIDI_TYPE, 0, 64, &[]).unwrap();
        let mut out = Vec::new();

        read_sequence(&buffer[..len], SEQUENCE_TYPE, MIDI_TYPE, 0, &mut out).unwrap();
        assert!(out.is_empty());

        read_sequence(&buffer, SEQUENCE_TYPE, MIDI_TYPE, 0, &mut out).unwrap();
        assert!(out.is_empty());
    }

    #[test]
    fn round_trips_note_and_midi_events() {
        let events = [
            note_on(2, 0, 1, 64, 1.0),
            note_off(7, 0, 1, 64, 0.25),
            midi1(9, 0, [0xB0, 7, 100]),
        ];
        let mut buffer = [0; 128];
        let len = write_sequence(&mut buffer, SEQUENCE_TYPE, MIDI_TYPE, 0, 64, &events).unwrap();
        let mut out = Vec::new();

        read_sequence(&buffer[..len], SEQUENCE_TYPE, MIDI_TYPE, 0, &mut out).unwrap();

        assert_eq!(out.len(), 3);
        assert!(matches!(
            out[0],
            ProcessEvent::NoteOn {
                sample_offset: 2,
                port_index: 0,
                channel: 1,
                key: 64,
                velocity,
                ..
            } if (velocity - 1.0).abs() < f64::EPSILON
        ));
        assert!(matches!(
            out[1],
            ProcessEvent::NoteOff {
                sample_offset: 7,
                port_index: 0,
                channel: 1,
                key: 64,
                velocity,
                ..
            } if (velocity - 32.0 / 127.0).abs() < f64::EPSILON
        ));
        assert!(matches!(
            out[2],
            ProcessEvent::Midi1 {
                sample_offset: 9,
                port_index: 0,
                data: [0xB0, 7, 100],
            }
        ));
    }

    #[test]
    fn decodes_zero_velocity_note_on_as_note_off() {
        let events = [note_on(0, 0, 0, 60, 0.0)];
        let mut buffer = [0; 64];
        let len = write_sequence(&mut buffer, SEQUENCE_TYPE, MIDI_TYPE, 0, 64, &events).unwrap();
        let mut out = Vec::new();

        read_sequence(&buffer[..len], SEQUENCE_TYPE, MIDI_TYPE, 0, &mut out).unwrap();

        assert!(matches!(
            out[0],
            ProcessEvent::NoteOff {
                key: 60,
                velocity,
                ..
            } if velocity == 0.0
        ));
    }

    #[test]
    fn skips_unknown_event_types_and_invalid_midi() {
        let events = [note_on(0, 0, 0, 60, 1.0)];
        let mut buffer = [0; 64];
        let len = write_sequence(&mut buffer, SEQUENCE_TYPE, MIDI_TYPE, 0, 64, &events).unwrap();

        let mut unknown_type = buffer;
        put_u32(&mut unknown_type, 28, MIDI_TYPE + 1);
        let mut out = Vec::new();
        read_sequence(&unknown_type[..len], SEQUENCE_TYPE, MIDI_TYPE, 0, &mut out).unwrap();
        assert!(out.is_empty());

        let mut invalid_status = buffer;
        invalid_status[32] = 0x20;
        read_sequence(
            &invalid_status[..len],
            SEQUENCE_TYPE,
            MIDI_TYPE,
            0,
            &mut out,
        )
        .unwrap();
        assert!(out.is_empty());
    }

    #[test]
    fn rejects_malformed_sequences() {
        let mut out = Vec::new();
        assert!(read_sequence(&[0; 15], SEQUENCE_TYPE, MIDI_TYPE, 0, &mut out).is_err());

        let mut buffer = [0; 64];
        let len = write_sequence(
            &mut buffer,
            SEQUENCE_TYPE,
            MIDI_TYPE,
            0,
            64,
            &[note_on(0, 0, 0, 60, 1.0)],
        )
        .unwrap();

        let mut wrong_type = buffer;
        put_u32(&mut wrong_type, 4, SEQUENCE_TYPE + 1);
        assert!(read_sequence(&wrong_type[..len], SEQUENCE_TYPE, MIDI_TYPE, 0, &mut out).is_err());

        let mut short_size = buffer;
        put_u32(&mut short_size, 0, 31);
        assert!(read_sequence(&short_size[..len], SEQUENCE_TYPE, MIDI_TYPE, 0, &mut out).is_err());

        let mut huge_body = buffer;
        put_u32(&mut huge_body, 24, u32::MAX);
        assert!(read_sequence(&huge_body[..len], SEQUENCE_TYPE, MIDI_TYPE, 0, &mut out).is_err());

        assert!(read_sequence(&buffer[..len - 1], SEQUENCE_TYPE, MIDI_TYPE, 0, &mut out).is_err());
    }

    #[test]
    fn rejects_non_frame_sequence_time_unit() {
        let mut buffer = [0; 64];
        let len = write_sequence(
            &mut buffer,
            SEQUENCE_TYPE,
            MIDI_TYPE,
            0,
            64,
            &[note_on(0, 0, 0, 60, 1.0)],
        )
        .unwrap();

        let mut bad_unit = buffer;
        put_u32(&mut bad_unit, 8, 99);
        let mut out = Vec::new();
        let err = read_sequence(&bad_unit[..len], SEQUENCE_TYPE, MIDI_TYPE, 0, &mut out)
            .expect_err("non-frame time unit should be rejected");
        assert!(matches!(err, HostError::Unsupported(_)));
        assert!(out.is_empty());
    }

    #[test]
    fn accepts_explicit_frame_time_unit_urid() {
        const FRAME_TIME_URID: u32 = 42;
        let mut buffer = [0; 64];
        let len = write_sequence(
            &mut buffer,
            SEQUENCE_TYPE,
            MIDI_TYPE,
            0,
            64,
            &[note_on(5, 0, 0, 60, 1.0)],
        )
        .unwrap();

        put_u32(&mut buffer, 8, FRAME_TIME_URID);
        let mut out = Vec::new();
        read_sequence_window(
            &buffer[..len],
            SEQUENCE_TYPE,
            MIDI_TYPE,
            FRAME_TIME_URID,
            0,
            0,
            &mut out,
        )
        .unwrap();
        assert_eq!(out.len(), 1);
        assert!(matches!(
            out[0],
            ProcessEvent::NoteOn {
                sample_offset: 5,
                key: 60,
                ..
            }
        ));
    }

    #[test]
    fn sub_block_windows_filter_and_rebase_events() {
        let events = [note_on(3, 0, 0, 60, 1.0), note_on(40, 0, 0, 61, 1.0)];
        let mut buffer = [0; 96];
        let len = write_sequence_window(
            &mut buffer,
            SEQUENCE_TYPE,
            MIDI_TYPE,
            0,
            16,
            32,
            64,
            &events,
        )
        .unwrap();

        // Only the event at 40 is inside [16, 48) and it is rebased to 24.
        assert_eq!(len, SEQUENCE_HEADER_BYTES + 24);
        assert_eq!(u32_at(&buffer, 0), 32);
        assert_eq!(i64_at(&buffer, SEQUENCE_HEADER_BYTES), 24);

        let mut out = Vec::new();
        read_sequence_window(&buffer[..len], SEQUENCE_TYPE, MIDI_TYPE, 0, 0, 16, &mut out).unwrap();
        assert!(matches!(
            out[0],
            ProcessEvent::NoteOn {
                sample_offset: 40,
                key: 61,
                ..
            }
        ));
    }

    #[test]
    fn sub_block_windows_exclude_events_at_the_end() {
        let events = [note_on(48, 0, 0, 60, 1.0)];
        let mut buffer = [0; 64];
        let len = write_sequence_window(
            &mut buffer,
            SEQUENCE_TYPE,
            MIDI_TYPE,
            0,
            16,
            32,
            64,
            &events,
        )
        .unwrap();

        // Frame 48 belongs to the next sub-block, not this one.
        assert_eq!(len, SEQUENCE_HEADER_BYTES);
    }

    #[test]
    fn sub_block_windows_clamp_past_end_events_to_last_frame() {
        let events = [note_on(200, 0, 0, 60, 1.0)];
        let mut buffer = [0; 64];
        let len = write_sequence_window(
            &mut buffer,
            SEQUENCE_TYPE,
            MIDI_TYPE,
            0,
            32,
            32,
            64,
            &events,
        )
        .unwrap();

        // Offsets beyond the block length are clamped into the final window.
        assert_eq!(len, SEQUENCE_HEADER_BYTES + 24);
        assert_eq!(i64_at(&buffer, SEQUENCE_HEADER_BYTES), 31);
    }
}
