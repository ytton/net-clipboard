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
        # Use system Chrome / Edge directly (no Playwright browser download needed)
        chrome_path = r"C:\Program Files\Google\Chrome\Application\chrome.exe"
        edge_path = r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"
        if Path(chrome_path).exists():
            browser = p.chromium.launch(headless=True, executable_path=chrome_path)
        elif Path(edge_path).exists():
            browser = p.chromium.launch(headless=True, executable_path=edge_path)
        else:
            browser = p.chromium.launch(headless=True)
        page = browser.new_page(viewport={"width": 1920, "height": 1080}, device_scale_factor=1)
        page.goto(HTML.as_uri(), wait_until="load")
        page.wait_for_timeout(150)
        duration = float(page.evaluate("() => window.__DURATION"))
        total_frames = int(round(duration * FPS))
        print(f"Rendering {total_frames} frames ({duration:.1f}s @ {FPS}fps) directly to ffmpeg...")

        cmd = [
            "ffmpeg", "-y",
            "-f", "image2pipe",
            "-vcodec", "png",
            "-r", str(FPS),
            "-i", "-",
            "-c:v", "libx264",
            "-preset", "medium",
            "-crf", "20",
            "-pix_fmt", "yuv420p",
            "-movflags", "+faststart",
            str(OUT_MP4),
        ]
        ff = subprocess.Popen(cmd, stdin=subprocess.PIPE, stderr=subprocess.PIPE)
        for i in range(total_frames):
            t = i / FPS
            page.evaluate("(t) => window.__setTime(t)", t)
            png_bytes = page.screenshot(type="png")
            ff.stdin.write(png_bytes)
            if i % 90 == 0 or i == total_frames - 1:
                print(f"  {i + 1}/{total_frames} ({t:.1f}s)", flush=True)
        ff.stdin.close()
        stderr = ff.stderr.read().decode("utf-8", "replace")
        ret = ff.wait()
        browser.close()

    if ret != 0:
        print(stderr, file=sys.stderr)
        sys.exit(ret)

    size_mb = OUT_MP4.stat().st_size / (1024 * 1024)
    print(f"DONE: {OUT_MP4} ({size_mb:.2f} MB)")

if __name__ == "__main__":
    main()
