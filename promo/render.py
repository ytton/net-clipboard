import os
import subprocess
import sys
from pathlib import Path
from playwright.sync_api import sync_playwright

ROOT = Path(r"d:\claude-repo\net-clipboard")
PROMO = ROOT / "promo"
FRAMES = PROMO / "frames"
HTML = PROMO / "promo.html"
OUT_MP4 = PROMO / "net-clipboard-promo.mp4"
FPS = 30

def main():
    FRAMES.mkdir(parents=True, exist_ok=True)
    for f in FRAMES.glob("*.png"):
        f.unlink()

    with sync_playwright() as p:
        # Use local Chrome channel if available for rock-solid font rendering
        browser = p.chromium.launch(headless=True)
        page = browser.new_page(viewport={"width": 1920, "height": 1080}, device_scale_factor=1)
        page.goto(HTML.as_uri(), wait_until="load")
        duration = float(page.evaluate("() => window.__DURATION"))
        total_frames = int(round(duration * FPS))
        print(f"Rendering {total_frames} frames ({duration:.1f}s @ {FPS}fps)...")
        for i in range(total_frames):
            t = i / FPS
            page.evaluate("(t) => window.__setTime(t)", t)
            page.screenshot(path=str(FRAMES / f"f_{i:05d}.png"), type="png")
            if i % 90 == 0 or i == total_frames - 1:
                print(f"  {i + 1}/{total_frames} ({t:.1f}s)")
        browser.close()

    cmd = [
        "ffmpeg", "-y",
        "-framerate", str(FPS),
        "-i", str(FRAMES / "f_%05d.png"),
        "-c:v", "libx264",
        "-preset", "medium",
        "-crf", "20",
        "-pix_fmt", "yuv420p",
        "-movflags", "+faststart",
        str(OUT_MP4),
    ]
    print("Encoding MP4 with ffmpeg...")
    res = subprocess.run(cmd, capture_output=True, text=True)
    if res.returncode != 0:
        print(res.stderr, file=sys.stderr)
        sys.exit(res.returncode)

    size_mb = OUT_MP4.stat().st_size / (1024 * 1024)
    print(f"DONE: {OUT_MP4} ({size_mb:.2f} MB)")

if __name__ == "__main__":
    main()
