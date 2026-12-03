"""Decode the unsigned fields of a Wayland presentation feedback receipt."""


UINT32_MAX = (1 << 32) - 1
HW_CLOCK = 0x2
HW_COMPLETION = 0x4


def decode_presented(arguments):
    """Return the timestamp, refresh estimate, sequence and raw feedback flags."""
    if not isinstance(arguments, (list, tuple)) or len(arguments) != 7:
        raise ValueError('presentation feedback requires seven uint32 fields')
    if any(type(value) is not int or not 0 <= value <= UINT32_MAX for value in arguments):
        raise ValueError('presentation feedback fields must be uint32 values')
    seconds_high, seconds_low, nanos, refresh, sequence_high, sequence_low, flags = arguments
    if nanos >= 1_000_000_000:
        raise ValueError('presentation feedback nanoseconds out of range')
    return {
        'timestamp_ns': ((seconds_high << 32) | seconds_low) * 1_000_000_000 + nanos,
        'refresh_ns': refresh,
        'sequence': (sequence_high << 32) | sequence_low,
        'flags': flags,
    }


def hardware_timing_reported(flags):
    """Whether the receipt reports both hardware timestamp and completion."""
    if type(flags) is not int or not 0 <= flags <= UINT32_MAX:
        raise ValueError('presentation flags must be a uint32 value')
    return flags & (HW_CLOCK | HW_COMPLETION) == (HW_CLOCK | HW_COMPLETION)
