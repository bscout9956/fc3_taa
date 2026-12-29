import subprocess
from pathlib import Path
base = Path(__file__).resolve().parent
p = subprocess.Popen([str(base / 'w32watch.exe')], stdout=subprocess.PIPE, text=True)
line = p.stdout.readline().strip()
addr = line.split('=')[-1]
print('child', p.pid, 'addr', addr, flush=True)
try:
    r = subprocess.run([str(base / 'hwbp32.exe'), str(p.pid), addr, '5'], capture_output=True, text=True, timeout=10)
    print(r.stdout)
    print(r.stderr)
except subprocess.TimeoutExpired as e:
    print('timeout', e.stdout, e.stderr)
p.kill()
