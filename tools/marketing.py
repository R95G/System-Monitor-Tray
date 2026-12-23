
"""Generates the marketing banners in assets/marketing/ from the app screenshots.

Run from the repo root:  python tools/marketing.py
"""
import os
from PIL import Image, ImageDraw, ImageFont, ImageFilter

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
A = os.path.join(ROOT, "assets")
M = os.path.join(A, "marketing")
os.makedirs(M, exist_ok=True)

F_BOLD = r"C:\Windows\Fonts\segoeuib.ttf"
F_SEMI = r"C:\Windows\Fonts\seguisb.ttf"
F_REG = r"C:\Windows\Fonts\segoeui.ttf"
F_LIGHT = r"C:\Windows\Fonts\segoeuil.ttf"

ACCENT = (76, 194, 255)
DARK_BG1, DARK_BG2 = (12, 16, 21), (26, 32, 40)
DARK_TXT, DARK_MUTED, DARK_PANEL = (255, 255, 255), (150, 160, 175), (31, 36, 44)
LIGHT_BG1, LIGHT_BG2 = (240, 243, 247), (255, 255, 255)
LIGHT_TXT, LIGHT_MUTED, LIGHT_PANEL = (15, 19, 24), (90, 100, 114), (228, 233, 240)


def font(p, s):
    return ImageFont.truetype(p, s)


def gradient(w, h, c1, c2):
    img = Image.new("RGB", (w, h), c1)
    d = ImageDraw.Draw(img)
    for y in range(h):
        f = y / max(1, h - 1)
        d.line([(0, y), (w, y)], fill=tuple(int(c1[i] + (c2[i] - c1[i]) * f) for i in range(3)))
    return img


def rounded(img, radius):
    mask = Image.new("L", img.size, 0)
    ImageDraw.Draw(mask).rounded_rectangle([0, 0, img.size[0] - 1, img.size[1] - 1], radius=radius, fill=255)
    out = img.convert("RGBA")
    out.putalpha(mask)
    return out


def glow(bg, box, colour=ACCENT, strength=90, blur=70):
    w, h = bg.size
    g = Image.new("RGBA", (w, h), (0, 0, 0, 0))
    d = ImageDraw.Draw(g)
    x, y, bw, bh = box
    d.rounded_rectangle([x - 30, y - 20, x + bw + 30, y + bh + 20], radius=60, fill=colour + (strength,))
    g = g.filter(ImageFilter.GaussianBlur(blur))
    bg.alpha_composite(g)


def paste_shot(bg, path, box, radius=18, shadow=True, valign="center"):
    im = Image.open(path).convert("RGB")
    bw, bh = box[2], box[3]
    sc = min(bw / im.width, bh / im.height)
    tw, th = int(im.width * sc), int(im.height * sc)
    im = rounded(im.resize((tw, th), Image.LANCZOS), radius)
    x = box[0] + (bw - tw) // 2
    y = box[1] + (bh - th) // 2 if valign == "center" else box[1]
    if shadow:
        sh = Image.new("RGBA", (tw + 120, th + 120), (0, 0, 0, 0))
        ImageDraw.Draw(sh).rounded_rectangle([60, 68, 60 + tw, 68 + th], radius=radius, fill=(0, 0, 0, 165))
        sh = sh.filter(ImageFilter.GaussianBlur(28))
        bg.paste(sh, (x - 60, y - 60), sh)
    bg.paste(im, (x, y), im)
    return (x, y, tw, th)


def chip(d, x, y, text, fnt, fg, bgc, padx=22, pady=12, radius=18):
    w = d.textlength(text, font=fnt)
    h = fnt.size
    d.rounded_rectangle([x, y, x + w + padx * 2, y + h + pady * 2], radius=radius, fill=bgc)
    d.text((x + padx, y + pady - 2), text, font=fnt, fill=fg)
    return x + w + padx * 2 + 14


def centre(d, y, text, fnt, fill, width):
    w = d.textlength(text, font=fnt)
    d.text(((width - w) / 2, y), text, font=fnt, fill=fill)


def hero(dark=True, out="hero.png", shot="screenshot.png"):
    W, H = 1280, 640
    bg = gradient(W, H, DARK_BG1 if dark else LIGHT_BG1, DARK_BG2 if dark else LIGHT_BG2).convert("RGBA")
    txt = DARK_TXT if dark else LIGHT_TXT
    muted = DARK_MUTED if dark else LIGHT_MUTED
    panel = DARK_PANEL + (255,) if dark else LIGHT_PANEL + (255,)
    glow(bg, (790, 80, 420, 500), ACCENT, 70 if dark else 40, 80)
    d = ImageDraw.Draw(bg)

    logo = Image.open(os.path.join(A, "logo.png")).convert("RGBA").resize((104, 104), Image.LANCZOS)
    bg.paste(logo, (72, 68), logo)
    d.text((200, 80), "System Monitor Tray", font=font(F_BOLD, 52), fill=txt)
    d.text((202, 146), "for local AI machines", font=font(F_LIGHT, 30), fill=ACCENT)

    d.text((72, 232), "CPU · RAM · Swap · VRAM · GPU load · Temperature · Power", font=font(F_REG, 26), fill=txt)
    d.text((72, 272), "one tiny card that stays on top — and costs nothing to run.", font=font(F_LIGHT, 24), fill=muted)

    x = 72
    for t in ["412 KB exe", "1.8 MB RAM", "0 % CPU", "no install", "Rust"]:
        x = chip(d, x, 340, t, font(F_SEMI, 22), txt, panel)

    d.text((72, 470), "Multi-GPU  ·  NVIDIA NVML + AMD/Intel DXGI  ·  spill warning", font=font(F_REG, 22), fill=muted)
    d.text((72, 506), "global hotkey  ·  transparency  ·  light & dark theme", font=font(F_REG, 22), fill=muted)
    d.text((72, 570), "github.com/R95G/System-Monitor-Tray", font=font(F_SEMI, 22), fill=ACCENT)

    paste_shot(bg, os.path.join(A, shot), (790, 50, 420, 540))
    bg.convert("RGB").save(os.path.join(M, out))
    print("wrote", out)


def split_text(bg, y, text, fnt, width, dark_fill, light_fill, split):
    """Draw a centred line twice, white on the dark half and dark on the light half."""
    W, H = bg.size
    tmp = Image.new("RGBA", (W, H), (0, 0, 0, 0))
    tw = ImageDraw.Draw(tmp).textlength(text, font=fnt)
    ImageDraw.Draw(tmp).text(((W - tw) / 2, y), text, font=fnt, fill=dark_fill)
    bg.alpha_composite(tmp.crop((0, 0, split, H)), (0, 0))
    tmp = Image.new("RGBA", (W, H), (0, 0, 0, 0))
    ImageDraw.Draw(tmp).text(((W - tw) / 2, y), text, font=fnt, fill=light_fill)
    bg.alpha_composite(tmp.crop((split, 0, W, H)), (split, 0))


def card_crop(path, out):
    """The card itself, without the desktop around it (the capture adds 70 px margins)."""
    im = Image.open(path).convert("RGB")
    box = (70, 70, 70 + 384, 70 + 465)
    im = im.crop(box)
    im.save(out)
    return out


def themes():
    W, H = 1280, 640
    bg = Image.new("RGB", (W, H), DARK_BG1)
    bg.paste(gradient(W // 2, H, LIGHT_BG1, LIGHT_BG2), (W // 2, 0))
    bg = bg.convert("RGBA")
    d = ImageDraw.Draw(bg)
    d.line([(W // 2, 0), (W // 2, H)], fill=(120, 130, 145, 90), width=2)

    split_text(bg, 44, "Follows Windows — light and dark", font(F_BOLD, 40), W, DARK_TXT, LIGHT_TXT, W // 2)

    dark_card = card_crop(os.path.join(A, "screenshot.png"), os.path.join(M, "_card_dark.png"))
    light_card = card_crop(os.path.join(A, "screenshot-light.png"), os.path.join(M, "_card_light.png"))
    paste_shot(bg, dark_card, (110, 130, 420, 400), radius=22)
    paste_shot(bg, light_card, (W // 2 + 110, 130, 420, 400), radius=22)

    d.text((W // 4 - 24, 556), "Dark", font=font(F_SEMI, 26), fill=DARK_TXT)
    d.text((W // 4 + W // 2 - 30, 556), "Light", font=font(F_SEMI, 26), fill=LIGHT_TXT)
    split_text(bg, 596, "paints its controls in the Windows accent colour", font(F_LIGHT, 22), W,
               DARK_MUTED, LIGHT_MUTED, W // 2)
    bg.convert("RGB").save(os.path.join(M, "themes.png"))
    for f in ("_card_dark.png", "_card_light.png"):
        os.remove(os.path.join(M, f))
    print("wrote themes.png")


def stats():
    W, H = 1280, 420
    bg = gradient(W, H, DARK_BG1, DARK_BG2).convert("RGBA")
    glow(bg, (60, 120, 300, 200), ACCENT, 50, 90)
    d = ImageDraw.Draw(bg)
    logo = Image.open(os.path.join(A, "logo.png")).convert("RGBA").resize((96, 96), Image.LANCZOS)
    bg.paste(logo, (72, 56), logo)
    d.text((190, 66), "Tiny by design", font=font(F_BOLD, 44), fill=DARK_TXT)
    d.text((192, 122), "System Monitor Tray", font=font(F_LIGHT, 26), fill=ACCENT)

    cells = [("412 KB", "one self-contained .exe"), ("~1.8 MB", "RAM while hidden"), ("~0 %", "CPU, always"), ("0", "installs, runtimes, admins")]
    x = 72
    for big, small in cells:
        d.rounded_rectangle([x, 190, x + 270, 330], radius=20, fill=DARK_PANEL + (255,))
        d.text((x + 24, 208), big, font=font(F_BOLD, 52), fill=ACCENT)
        d.text((x + 24, 280), small, font=font(F_REG, 21), fill=DARK_MUTED)
        x += 292
    d.text((72, 356), "written in Rust  ·  single binary  ·  no installer  ·  no admin rights  ·  nothing written next to the exe", font=font(F_LIGHT, 22), fill=DARK_MUTED)
    bg.convert("RGB").save(os.path.join(M, "stats.png"))
    print("wrote stats.png")


def backends():
    W, H = 1280, 420
    bg = gradient(W, H, DARK_BG1, DARK_BG2).convert("RGBA")
    d = ImageDraw.Draw(bg)
    centre(d, 46, "One card, every GPU", font(F_BOLD, 42), DARK_TXT, W)

    cols = [
        ("NVIDIA", "NVML", "VRAM · load · temperature · power", "nvml.dll loads only when an NVIDIA card is present"),
        ("AMD / Intel", "DXGI + WDDM counters", "VRAM · load", "no vendor SDK, no extra download"),
    ]
    x = 72
    for vendor, tech, rows, note in cols:
        d.rounded_rectangle([x, 130, x + 540, 330], radius=22, fill=DARK_PANEL + (255,))
        d.text((x + 30, 150), vendor, font=font(F_BOLD, 34), fill=DARK_TXT)
        d.text((x + 30, 200), tech, font=font(F_SEMI, 28), fill=ACCENT)
        d.text((x + 30, 246), rows, font=font(F_REG, 22), fill=DARK_TXT)
        d.text((x + 30, 284), note, font=font(F_LIGHT, 19), fill=DARK_MUTED)
        x += 568
    centre(d, 360, "discrete GPU preferred  ·  multi-GPU aggregated  ·  no GPU polling while the card is hidden", font(F_LIGHT, 22), DARK_MUTED, W)
    bg.convert("RGB").save(os.path.join(M, "backends.png"))
    print("wrote backends.png")


def anatomy():
    W, H = 1280, 640
    bg = gradient(W, H, DARK_BG1, DARK_BG2).convert("RGBA")
    d = ImageDraw.Draw(bg)
    paste_shot(bg, os.path.join(A, "screenshot.png"), (70, 60, 420, 520))
    x = 600
    d.text((x, 60), "What each row tells you", font=font(F_BOLD, 40), fill=DARK_TXT)
    d.text((x, 114), "for local AI workloads", font=font(F_LIGHT, 28), fill=ACCENT)
    notes = [
        ("VRAM", "warns only at 95 % / 99 % — 92 % with a model loaded is healthy"),
        ("Shared", "appears only when a model spills out of VRAM into system RAM"),
        ("Peak VRAM", "hover the VRAM row: highest usage since start"),
        ("GPU load", "the busiest engine, the same view Task Manager gives"),
        ("Temperature / Power", "spot throttling and power limits on long runs"),
        ("RAM / Swap", "commit or page-file metric, your choice"),
    ]
    y = 172
    for name, desc in notes:
        d.rounded_rectangle([x, y + 6, x + 8, y + 30], radius=4, fill=ACCENT)
        d.text((x + 24, y), name, font=font(F_SEMI, 24), fill=DARK_TXT)
        d.text((x + 24, y + 32), desc, font=font(F_LIGHT, 20), fill=DARK_MUTED)
        y += 74
    bg.convert("RGB").save(os.path.join(M, "anatomy.png"))
    print("wrote anatomy.png")


def features():
    W, H = 1280, 720
    bg = gradient(W, H, DARK_BG1, DARK_BG2).convert("RGBA")
    glow(bg, (60, 80, 400, 520), ACCENT, 55, 90)
    d = ImageDraw.Draw(bg)
    paste_shot(bg, os.path.join(A, "settings.png"), (70, 60, 430, 600), radius=16)
    x0 = 570
    d.text((x0, 70), "Every switch you need", font=font(F_BOLD, 42), fill=DARK_TXT)
    d.text((x0, 124), "and nothing you don't", font=font(F_LIGHT, 30), fill=ACCENT)
    items = [
        "Layer over: desktop · windowed apps · full-screen apps",
        "Transparency slider (numbers stay opaque)",
        "Record your own show/hide hotkey",
        "VRAM · GPU load · GPU temp · GPU power — pick any",
        "CPU · RAM · Swap rows, commit or page-file metric",
        "Update every 1 / 2 / 5 / 10 seconds",
        "Start with Windows",
        "Follows Windows light/dark + accent colour",
    ]
    y = 190
    for it in items:
        d.ellipse([x0, y + 9, x0 + 10, y + 19], fill=ACCENT)
        d.text((x0 + 26, y), it, font=font(F_REG, 23), fill=DARK_TXT)
        y += 44
    x = x0
    for t in ["412 KB", "1.8 MB RAM", "0 % CPU"]:
        x = chip(d, x, 566, t, font(F_SEMI, 22), DARK_TXT, DARK_PANEL + (255,))
    bg.convert("RGB").save(os.path.join(M, "features.png"))
    print("wrote features.png")


def square():
    W = H = 1080
    bg = gradient(W, H, DARK_BG1, DARK_BG2).convert("RGBA")
    glow(bg, (520, 420, 460, 520), ACCENT, 60, 90)
    d = ImageDraw.Draw(bg)
    logo = Image.open(os.path.join(A, "logo.png")).convert("RGBA").resize((120, 120), Image.LANCZOS)
    bg.paste(logo, (80, 76), logo)
    d.text((80, 226), "System Monitor Tray", font=font(F_BOLD, 62), fill=DARK_TXT)
    d.text((80, 306), "for local AI machines", font=font(F_LIGHT, 34), fill=ACCENT)
    x = 80
    for t in ["412 KB exe", "1.8 MB RAM", "0 % CPU"]:
        x = chip(d, x, 380, t, font(F_SEMI, 24), DARK_TXT, DARK_PANEL + (255,))
    paste_shot(bg, os.path.join(A, "tray-menu.png"), (520, 420, 480, 540))
    d.text((80, 500), "VRAM · GPU load · temp · power", font=font(F_REG, 26), fill=DARK_TXT)
    d.text((80, 542), "spill warning · peak VRAM · multi-GPU", font=font(F_REG, 26), fill=DARK_TXT)
    d.text((80, 584), "global hotkey · transparency · resize", font=font(F_REG, 26), fill=DARK_TXT)
    d.text((80, 980), "github.com/R95G/System-Monitor-Tray", font=font(F_SEMI, 26), fill=ACCENT)
    bg.convert("RGB").save(os.path.join(M, "square.png"))
    print("wrote square.png")


if __name__ == "__main__":
    hero(dark=True, out="hero-dark.png", shot="tray-menu.png")
    hero(dark=False, out="hero-light.png", shot="screenshot-light.png")
    hero(dark=True, out="social-preview.png", shot="tray-menu.png")
    themes()
    stats()
    backends()
    anatomy()
    features()
    square()
