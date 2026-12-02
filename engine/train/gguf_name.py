# Prints a GGUF file's name metadata (what base model it was made from), reading only its header.
#   python engine/train/gguf_name.py models/model.gguf
import struct, sys

def read(f, fmt):
    return struct.unpack('<' + fmt, f.read(struct.calcsize('<' + fmt)))[0]

def string(f):
    return f.read(read(f, 'Q')).decode('utf-8', 'replace')

SIZES = {0: 'B', 1: 'b', 2: 'H', 3: 'h', 4: 'I', 5: 'i', 6: 'f', 7: '?', 10: 'Q', 11: 'q', 12: 'd'}

def value(f, t):
    if t == 8:
        return string(f)
    if t == 9:
        et, n = read(f, 'I'), read(f, 'Q')
        items = [value(f, et) for _ in range(n)]
        return items if n <= 8 else f'[{n} items]'
    return read(f, SIZES[t])

with open(sys.argv[1], 'rb') as f:
    assert f.read(4) == b'GGUF', 'not a GGUF file'
    read(f, 'I'); read(f, 'Q'); n = read(f, 'Q')
    for _ in range(n):
        k = string(f); v = value(f, read(f, 'I'))
        if k.startswith('general.') and k not in ('general.alignment',) or k.endswith('expert_count') or k.endswith('block_count'):
            print(k, '=', v)
