"""Poll the shared-section camera position until it is stable.

usage: poll_pos.py [max_seconds]
Reads Local\\FC3TAA_Cam floats at offset 60/64/68 every 0.4 s; prints STABLE <x y z>
when three consecutive reads are bit-identical, else TIMEOUT.
"""
import mmap
import struct
import sys
import time

max_s = float(sys.argv[1]) if len(sys.argv) > 1 else 20.0
m = mmap.mmap(-1, 1024, tagname='Local\\FC3TAA_Cam')
last = None
stable = 0
t0 = time.time()
while time.time() - t0 < max_s:
    b = m[:]
    pos = struct.unpack_from('<3f', b, 60)
    if pos == last:
        stable += 1
    else:
        stable = 1
        last = pos
    print('pos %r stable=%d' % (pos, stable), flush=True)
    if stable >= 3:
        m.close()
        print('STABLE %.17g %.17g %.17g' % last)
        sys.exit(0)
    time.sleep(0.4)
m.close()
print('TIMEOUT last=%r' % (last,))
sys.exit(2)