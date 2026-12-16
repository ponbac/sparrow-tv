"""Render Zippa launcher assets from the TV banner with librsvg."""
import hashlib
import json
from pathlib import Path
from subprocess import run
from xml.etree import ElementTree as ET

root = Path(__file__).resolve().parents[1]
res = root / "app/src-shield/android/app/src/main/res"
icons = root / "release/icons"
ET.register_namespace("", "http://www.w3.org/2000/svg")
banner = ET.parse(icons / "zippa.svg").getroot()
background = banner.find(".//*[@id='iris']")
mark = banner.find(".//*[@id='zigzag']")
mark.tail = None
iris = background.attrib["fill"]


def render(path, svg, width):
    path.parent.mkdir(parents=True, exist_ok=True)
    run(["rsvg-convert", "-w", str(width), "-o", path], input=ET.tostring(svg), check=True)


def icon(radius=None, foreground=True):
    svg = ET.Element("svg", viewBox="0 0 100 100")
    if radius is not None:
        ET.SubElement(svg, "rect", width="100", height="100", rx=str(radius), fill=iris)
    if foreground:
        svg.append(mark)
    return svg


render(res / "drawable-xhdpi/tv_banner.png", banner, 320)
banner.remove(background)
banner.set("viewBox", "40 50 240 80")
render(root / "crates/sparrow-guide-session/assets/brand/drawable-nodpi/zippa.png", banner, 960)
contract = root / "release/appimage.json"
package = json.loads(contract.read_text())
desktop = root / "release" / package["icon"]["path"]
render(desktop, icon(22), package["icon"]["width"])
package["icon"]["sha256"] = hashlib.sha256(desktop.read_bytes()).hexdigest()
contract.write_text(json.dumps(package, indent=2) + "\n")

favicon = icon(22)
ET.indent(favicon)
(root / "app/public/favicon.svg").write_bytes(ET.tostring(favicon) + b"\n")

sizes = {"mdpi": 48, "hdpi": 72, "xhdpi": 96, "xxhdpi": 144, "xxxhdpi": 192}
for density, size in sizes.items():
    folder = res / f"mipmap-{density}"
    render(folder / "ic_launcher.png", icon(22), size)
    render(folder / "ic_launcher_round.png", icon(50), size)
    # The adaptive XML applies the inset. Android tints the monochrome layer by alpha.
    layer_size = size * 108 // 48
    render(folder / "ic_launcher_background.png", icon(0, False), layer_size)
    foreground = folder / "ic_launcher_foreground.png"
    render(foreground, icon(), layer_size)
    (folder / "ic_launcher_monochrome.png").write_bytes(foreground.read_bytes())
