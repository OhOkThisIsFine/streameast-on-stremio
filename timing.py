"""Translate MPEG-TS clock fields on an explicit broadcast change, without re-encoding."""

HZ = 90000
MASK = (1 << 33) - 1
PACKET = 188


def _fields(data: bytes):
    """Yield clock kind and byte index. Only ordinary unscrambled MPEG-2 PES is supported."""
    for base in range(0, len(data), PACKET):
        end = base + PACKET
        if end > len(data) or data[base] != 0x47 or data[base + 3] & 0xC0:
            raise ValueError("Invalid transport packet")
        flags = data[base + 3]
        pos = base + 4
        if flags & 0x20:
            length = data[pos]
            pos += length + 1
            if pos > end:
                raise ValueError("Invalid adaptation field")
            if length:
                idx = base + 6
                for flag in (0x10, 0x08):
                    if data[base + 5] & flag:
                        if idx + 6 > pos:
                            raise ValueError("Truncated clock")
                        yield "pcr", idx
                        idx += 6
        if not flags & 0x10 or not data[base + 1] & 0x40 or pos + 4 > end:
            continue
        if data[pos:pos + 3] != b"\x00\x00\x01":
            continue
        stream = data[pos + 3]
        if not 0xC0 <= stream <= 0xEF and stream != 0xBD:
            continue
        if pos + 9 > end or data[pos + 6] & 0xC0 != 0x80:
            raise ValueError("Unsupported PES")
        clocks = data[pos + 7] >> 6
        if clocks & 2:
            size = 10 if clocks == 3 else 5
            if data[pos + 8] < size or pos + 9 + size > end:
                raise ValueError("Split timestamp")
            yield "video" if stream >= 0xE0 else "audio", pos + 9
            if clocks == 3:
                yield "dts", pos + 14


def _read(data: bytes, i: int) -> int:
    if not data[i] & data[i + 2] & data[i + 4] & 1:
        raise ValueError("Invalid timestamp marker")
    return (((data[i] >> 1) & 7) << 30 | data[i + 1] << 22 |
            data[i + 2] >> 1 << 15 | data[i + 3] << 7 | data[i + 4] >> 1)


def first_video(data: bytes) -> int | None:
    try:
        return next((_read(data, i) for kind, i in _fields(data) if kind == "video"), None)
    except ValueError:
        return None


def translate(data: bytes, offset: int) -> bytes:
    """Shift audio, video, decode and program clocks by the same 90 kHz delta."""
    if not offset:
        return data
    result = bytearray(data)
    try:
        for kind, i in _fields(data):
            if kind == "pcr":
                raw = int.from_bytes(data[i:i + 5], "big")
                shifted = (((raw >> 7) + offset) & MASK) << 7 | (raw & 127)
                result[i:i + 5] = shifted.to_bytes(5, "big")
            else:
                pts = (_read(data, i) + offset) & MASK
                result[i:i + 5] = bytes(((data[i] & 0xF0) | ((pts >> 30) << 1) | 1,
                                         (pts >> 22) & 255, ((pts >> 14) & 254) | 1,
                                         (pts >> 7) & 255, ((pts << 1) & 254) | 1))
    except ValueError:
        return data
    return bytes(result)
