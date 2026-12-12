"""Builds KI's app icons from assets/brand/icon.svg: ki.ico and ki.res (Windows), ki.icns (macOS)
and ki-512.png (Linux). Needs Python 3 and Edge or Chrome to draw the SVG.

    python tools/icons.py
"""
import base64, os, re, struct, subprocess, sys, tempfile
from pathlib import Path

brand = Path(__file__).resolve().parent.parent / 'assets' / 'brand'
svg = (brand / 'icon.svg').read_text(encoding='utf-8')
SIZES = [16, 24, 32, 48, 64, 128, 256, 512, 1024]

page = f"""<!doctype html><body><pre id=out></pre><script>
(async () => {{
  const img = new Image();
  img.src = 'data:image/svg+xml;base64,{base64.b64encode(svg.encode()).decode()}';
  await img.decode();
  const out = [];
  for (const n of {SIZES}) {{
    const c = document.createElement('canvas'); c.width = c.height = n;
    const g = c.getContext('2d'); g.imageSmoothingQuality = 'high';
    g.drawImage(img, 0, 0, n, n);
    out.push(n + ' ' + c.toDataURL('image/png').split(',')[1]);
  }}
  document.getElementById('out').textContent = out.join(' ');
}})();
</script>"""

browsers = [
    r'C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe',
    r'C:\Program Files\Google\Chrome\Application\chrome.exe',
    '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
    'google-chrome', 'chromium',
]
browser = next((b for b in browsers if os.path.isfile(b) or not os.path.isabs(b)), None)
with tempfile.TemporaryDirectory() as tmp:
    html = Path(tmp) / 'icon.html'
    html.write_text(page, encoding='utf-8')
    dom = subprocess.run(
        [browser, '--headless=new', '--disable-gpu', f'--user-data-dir={tmp}/profile',
         '--virtual-time-budget=5000', '--dump-dom', html.as_uri()],
        capture_output=True, text=True, timeout=60).stdout

parts = re.search(r'<pre id="out">(.*?)</pre>', dom, re.S).group(1).split()
png = {int(n): base64.b64decode(d) for n, d in zip(parts[::2], parts[1::2])}
assert sorted(png) == SIZES, 'the browser drew nothing'

# ICO: a directory of PNG images (Windows Vista and later read PNG entries).
ico_sizes = [16, 24, 32, 48, 64, 128, 256]
head = struct.pack('<HHH', 0, 1, len(ico_sizes))
offset = 6 + 16 * len(ico_sizes)
dirs, data = b'', b''
for n in ico_sizes:
    d = png[n]
    dirs += struct.pack('<BBBBHHII', n % 256, n % 256, 0, 0, 1, 32, len(d), offset + len(data))
    data += d
(brand / 'ki.ico').write_bytes(head + dirs + data)

# ICNS: typed PNG chunks.
types = {'icp4': 16, 'icp5': 32, 'icp6': 64, 'ic07': 128, 'ic08': 256, 'ic09': 512, 'ic10': 1024,
         'ic11': 32, 'ic12': 64, 'ic13': 256, 'ic14': 512}
body = b''.join(t.encode() + struct.pack('>I', 8 + len(png[n])) + png[n] for t, n in types.items())
(brand / 'ki.icns').write_bytes(b'icns' + struct.pack('>I', 8 + len(body)) + body)

# RES: the Windows resource file the linker takes as is (see build.rs). Group icon 1 is
# what Explorer shows and what GPUI loads for the window.
def entry(kind, name, data, flags):
    head = struct.pack('<IIHHHHIHHII', len(data), 32, 0xFFFF, kind, 0xFFFF, name, 0, flags, 0x0409, 0, 0)
    return head + data + bytes(1) * (-len(data) % 4)
res = struct.pack('<IIHHHHIHHII', 0, 32, 0xFFFF, 0, 0xFFFF, 0, 0, 0, 0, 0, 0)
group = struct.pack('<HHH', 0, 1, len(ico_sizes))
for i, n in enumerate(ico_sizes, 1):
    res += entry(3, i, png[n], 0x1010)  # RT_ICON
    group += struct.pack('<BBBBHHIH', n % 256, n % 256, 0, 0, 1, 32, len(png[n]), i)
res += entry(14, 1, group, 0x1030)  # RT_GROUP_ICON
(brand / 'ki.res').write_bytes(res)

(brand / 'ki-512.png').write_bytes(png[512])
print('wrote ki.ico, ki.icns, ki.res, ki-512.png in', brand)
