"""BLAKE3 (plain hash mode) in pure Python, so the fuzzer can re-tag the frames, index and trailer
it mutates without any package outside the standard library. Slow (about 0.5 MB/s); the archives
it is used on are small."""
import struct

IV = (0x6A09E667, 0xBB67AE85, 0x3C6EF372, 0xA54FF53A, 0x510E527F, 0x9B05688C, 0x1F83D9AB, 0x5BE0CD19)
CHUNK_START, CHUNK_END, PARENT, ROOT = 1, 2, 4, 8
M = 0xFFFFFFFF
_PERM = (2, 6, 3, 10, 7, 0, 4, 13, 1, 11, 12, 5, 9, 14, 15, 8)


def _schedule():
    rounds, order = [], list(range(16))
    for _ in range(7):
        rounds.append(tuple(order))
        order = [order[p] for p in _PERM]
    return tuple(rounds)


_ROUNDS = _schedule()
# Columns, then diagonals: the four state words each G works on.
_G = ((0, 4, 8, 12), (1, 5, 9, 13), (2, 6, 10, 14), (3, 7, 11, 15),
      (0, 5, 10, 15), (1, 6, 11, 12), (2, 7, 8, 13), (3, 4, 9, 14))


def _compress(cv, m, counter, block_len, flags):
    """The first 8 words of the compression function's output (the chaining value)."""
    v = [cv[0], cv[1], cv[2], cv[3], cv[4], cv[5], cv[6], cv[7], IV[0], IV[1], IV[2], IV[3],
         counter & M, counter >> 32, block_len, flags]
    for order in _ROUNDS:
        i = 0
        for a, b, c, d in _G:
            va, vb, vc, vd = v[a], v[b], v[c], v[d]
            va = (va + vb + m[order[i]]) & M
            vd ^= va
            vd = (vd >> 16 | vd << 16) & M
            vc = (vc + vd) & M
            vb ^= vc
            vb = (vb >> 12 | vb << 20) & M
            va = (va + vb + m[order[i + 1]]) & M
            vd ^= va
            vd = (vd >> 8 | vd << 24) & M
            vc = (vc + vd) & M
            vb ^= vc
            vb = (vb >> 7 | vb << 25) & M
            v[a], v[b], v[c], v[d] = va, vb, vc, vd
            i += 2
    return [v[i] ^ v[i + 8] for i in range(8)]


def _chunk(data, start, end, counter, root):
    """Chaining value of the chunk data[start:end] (at most 1,024 bytes)."""
    cv = IV
    flags = CHUNK_START
    pos = start
    while True:
        last = end - pos <= 64
        block = data[pos:min(pos + 64, end)]
        block_len = len(block)
        if block_len < 64:
            block = block + bytes(64 - block_len)
        if last:
            flags |= CHUNK_END | (ROOT if root else 0)
        cv = _compress(cv, struct.unpack("<16I", block), counter, block_len, flags)
        if last:
            return cv
        flags = 0
        pos += 64


def blake3(data, length=32):
    """The first `length` (at most 32) bytes of BLAKE3(data)."""
    data = bytes(data)
    chunks = max(1, (len(data) + 1023) // 1024)
    if chunks == 1:
        cv = _chunk(data, 0, len(data), 0, True)
    else:
        stack = []
        for n in range(chunks - 1):
            cv = _chunk(data, n * 1024, n * 1024 + 1024, n, False)
            done = n + 1
            while done & 1 == 0:
                cv = _compress(IV, stack.pop() + cv, 0, 64, PARENT)
                done >>= 1
            stack.append(cv)
        cv = _chunk(data, (chunks - 1) * 1024, len(data), chunks - 1, False)
        while len(stack) > 1:
            cv = _compress(IV, stack.pop() + cv, 0, 64, PARENT)
        cv = _compress(IV, stack.pop() + cv, 0, 64, PARENT | ROOT)
    return struct.pack("<8I", *cv)[:length]
