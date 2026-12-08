#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""AnkiHub 桌面端图标生成器（矢量主源）。

主题：一叠扇形 Anki 卡片 + 蓝紫卡面牌组树 —— 直接体现「Anki 牌组 / 卡片」元素。

两种构图（motif）：
- deck（默认）：一叠玻璃卡片，前景卡上是 Anki 蓝紫卡面 + 牌组树符号。
- tree：早期方案，中央枢纽牌组 + 三个子牌组（保留作备选）。

设计语言（Apple HIG / macOS）：
- 连续曲率超椭圆容器（squircle, n=5）
- 低饱和同色相渐变底 + 顶部光源 + 冷调暗角
- 玻璃卡片：半透明白 + 折射描边 + 分层景深投影
- 单一视觉重心：前景蓝紫卡面

配色在 PALETTES 中集中定义，改色只改这里。

用法：
    python3 build-icon.py [palette] [motif] > app-icon.svg
    palette ∈ dream | lavender | slate | mist | ink
    motif  ∈ deck | tree
"""
import math
import sys

CANVAS = 1024
BG_A = 412.0          # 背景 squircle 半宽（824/2，macOS 常规留白）
N = 5.0               # 超椭圆指数


# --------------------------------------------------------------------------
# 配色方案
# --------------------------------------------------------------------------
PALETTES = {
    # D. 梦境蓝紫：取自参考图 —— 天空蓝 → 淡紫 → 紫罗兰 → 深靛，高明度玻璃质感
    'dream': {
        'name': '梦境蓝紫 Dream',
        'bg': ['#7EB4F2', '#9E93E4', '#6B46BE'],
        'light': ('#FFFFFF', 0.52),
        'vig': ('#2E1E78', 0.42),
        'field_hi': ('#6FA8F0', 0.40),
        'field_lo': ('#A85FE4', 0.48),
        'field_ct': ('#AFA0EC', 0.22),
        'bokeh': ('#FFFFFF', 0.34),
        'glass': ('#FFFFFF', 0.62),
        'tile': ['#7B9BF2', '#4E62D4', '#3A4FB8'],
        'glyph': ['#FFFFFF', '#FFFFFF', '#FFFFFF'],
        'glyph_dark': False,
        'link': ('#FFFFFF', '#C9DCFF'),
        'link_op': (0.9, 0.6),
        'halo': ('#CFE0FF', 0.5),
        'shadow': ('#2A1E63', 0.40),
        'arc': ('#FFFFFF', 0.6),
        'rim': ('#FFFFFF', 0.34),
        'sheen': ('#FFFFFF', 0.5),
    },
    # E. 淡紫玻璃：参考图去掉高饱和后的收敛版
    'lavender': {
        'name': '淡紫玻璃 Lavender',
        'bg': ['#8CB2EC', '#AEA0E0', '#7159BC'],
        'light': ('#FFFFFF', 0.44),
        'vig': ('#2E1E78', 0.36),
        'field_hi': ('#7CAEEA', 0.32),
        'field_lo': ('#A87CDD', 0.32),
        'field_ct': ('#C6B6EA', 0.20),
        'bokeh': ('#FFFFFF', 0.26),
        'glass': ('#FFFFFF', 0.66),
        'tile': ['#8AA4EE', '#5C6FD2', '#4054B4'],
        'glyph': ['#FFFFFF', '#FFFFFF', '#FFFFFF'],
        'glyph_dark': False,
        'link': ('#FFFFFF', '#C9DCFF'),
        'link_op': (0.88, 0.6),
        'halo': ('#D6E4FF', 0.42),
        'shadow': ('#2A1E63', 0.36),
        'arc': ('#FFFFFF', 0.55),
        'rim': ('#FFFFFF', 0.3),
        'sheen': ('#FFFFFF', 0.46),
    },
    # A. 石墨蓝：冷灰蓝深底 + 银白字形
    'slate': {
        'name': '石墨蓝 Slate',
        'bg': ['#6B7C96', '#45536E', '#1F2839'],
        'light': ('#FFFFFF', 0.24),
        'vig': ('#0B1220', 0.46),
        'field_hi': ('#A9C6EA', 0.20),
        'field_lo': ('#5D7FA8', 0.16),
        'field_ct': ('#8FA9CC', 0.12),
        'bokeh': ('#FFFFFF', 0.12),
        'glass': ('#FFFFFF', 0.34),
        'tile': ['#FBFCFE', '#E8EDF5', '#C3CEDE'],
        'glyph': ['#FBFCFE', '#E8EDF5', '#C3CEDE'],
        'glyph_dark': False,
        'link': ('#F2F6FC', '#A9C0DC'),
        'link_op': (0.92, 0.55),
        'halo': ('#CFE0F5', 0.62),
        'shadow': ('#0A0F1A', 0.48),
        'arc': ('#FFFFFF', 0.55),
        'rim': ('#FFFFFF', 0.20),
        'sheen': ('#FFFFFF', 0.42),
    },
    # B. 雾霭蓝：浅色底 + 深墨字形
    'mist': {
        'name': '雾霭蓝 Mist',
        'bg': ['#FBFCFE', '#E7EDF6', '#CBD7E8'],
        'light': ('#FFFFFF', 0.62),
        'vig': ('#5D6E8A', 0.20),
        'field_hi': ('#FFFFFF', 0.55),
        'field_lo': ('#8FA6C6', 0.20),
        'field_ct': ('#AFC4E0', 0.18),
        'bokeh': ('#FFFFFF', 0.35),
        'glass': ('#FFFFFF', 0.72),
        'tile': ['#3E4E6B', '#2C3A54', '#1D283C'],
        'glyph': ['#3E4E6B', '#2C3A54', '#1D283C'],
        'glyph_dark': True,
        'link': ('#27364F', '#5A7194'),
        'link_op': (0.9, 0.7),
        'halo': ('#FFFFFF', 0.42),
        'shadow': ('#4A5C7A', 0.30),
        'arc': ('#FFFFFF', 0.75),
        'rim': ('#FFFFFF', 0.85),
        'sheen': ('#FFFFFF', 0.60),
    },
    # F. 丝绸蓝紫：参考图 3D 玻璃质感（饱和蓝紫底 + 真磨砂玻璃卡 + 浮雕瓦片）
    'silk': {
        'name': '丝绸蓝紫 Silk',
        'bg': ['#A6CBF0', '#4A6FCB', '#2A44B2'],
        'light': ('#FFFFFF', 0.92),
        'vig': ('#101E63', 0.30),
        'field_hi': ('#EAF4FF', 0.55),
        'field_lo': ('#9B4FC6', 0.55),
        'field_ct': ('#6FA8E8', 0.30),
        'bokeh': ('#FFFFFF', 0.35),
        'glass': ('#FFFFFF', 0.30),
        'tile': ['#7FA8F0', '#4E6BD8', '#3C4FB4'],
        'glyph': ['#FFFFFF', '#FFFFFF', '#FFFFFF'],
        'glyph_dark': False,
        'link': ('#FFFFFF', '#C9DCFF'),
        'link_op': (0.9, 0.6),
        'halo': ('#CFE0FF', 0.5),
        'shadow': ('#141C5C', 0.45),
        'arc': ('#FFFFFF', 0.6),
        'rim': ('#FFFFFF', 0.34),
        'sheen': ('#FFFFFF', 0.5),
    },
    # C. 墨蓝：近黑深蓝底 + 冷白字形
    'ink': {
        'name': '墨蓝 Ink',
        'bg': ['#2B3B55', '#16223A', '#080D18'],
        'light': ('#BBD6F5', 0.20),
        'vig': ('#03070E', 0.55),
        'field_hi': ('#6FA8DC', 0.18),
        'field_lo': ('#3E6E9C', 0.14),
        'field_ct': ('#54739E', 0.12),
        'bokeh': ('#FFFFFF', 0.10),
        'glass': ('#FFFFFF', 0.26),
        'tile': ['#F2F7FD', '#DCE7F5', '#AFC1DA'],
        'glyph': ['#F2F7FD', '#DCE7F5', '#AFC1DA'],
        'glyph_dark': False,
        'link': ('#EAF2FC', '#8FB2D8'),
        'link_op': (0.92, 0.55),
        'halo': ('#9FD4F5', 0.55),
        'shadow': ('#000308', 0.60),
        'arc': ('#FFFFFF', 0.50),
        'rim': ('#FFFFFF', 0.16),
        'sheen': ('#FFFFFF', 0.34),
    },
}


def squircle(cx, cy, w, h, n=N, steps=192):
    """连续曲率超椭圆路径（|x/a|^n + |y/b|^n = 1）。"""
    a, b = w / 2.0, h / 2.0
    e = 2.0 / n
    pts = []
    for i in range(steps):
        t = 2 * math.pi * i / steps
        ct, st = math.cos(t), math.sin(t)
        x = cx + a * math.copysign(abs(ct) ** e, ct)
        y = cy + b * math.copysign(abs(st) ** e, st)
        pts.append((x, y))
    return "M " + " L ".join("%.2f,%.2f" % p for p in pts) + " Z"


def rr_path(x, y, w, h, r):
    """普通圆角矩形路径（卡片用）。"""
    return ("M %.2f,%.2f H %.2f A %.2f,%.2f 0 0 1 %.2f,%.2f V %.2f "
            "A %.2f,%.2f 0 0 1 %.2f,%.2f H %.2f A %.2f,%.2f 0 0 1 %.2f,%.2f "
            "V %.2f A %.2f,%.2f 0 0 1 %.2f,%.2f Z") % (
        x + r, y,
        x + w - r, r, r, x + w, y + r,
        y + h - r, r, r, x + w - r, y + h,
        x + r, r, r, x, y + h - r,
        y + r, r, r, x + r, y)


def build_deck(p):
    """构图：扇形玻璃卡片堆 + 前景 Anki 蓝紫卡面（牌组树符号）。"""
    s = []
    add = s.append

    # ---- 卡片几何 ----
    cw, ch = 372.0, 466.0       # 卡片尺寸
    cr = 58.0                   # 卡片圆角
    front_c = (512.0, 512.0)    # 前景卡中心
    cards = [
        # (中心x, 中心y, 旋转角, 宽, 高, 不透明度, 模糊)
        (432.0, 486.0, -32.0, cw * 0.97, ch * 0.97, 0.72, 0.8),
        (594.0, 474.0, 21.0, cw * 0.97, ch * 0.97, 0.76, 0.8),
        (512.0, 512.0, -8.0, cw, ch, 1.0, 0.0),
    ]

    # ---- 卡面瓦片 ----
    tile_w = 224.0
    tile_cx, tile_cy = 512.0, 500.0

    add('<svg xmlns="http://www.w3.org/2000/svg" width="1024" height="1024" '
        'viewBox="0 0 1024 1024">')
    add('<defs>')
    add('<linearGradient id="bg" x1="0.1" y1="0" x2="0.92" y2="1">'
        '<stop offset="0" stop-color="%s"/>'
        '<stop offset="0.5" stop-color="%s"/>'
        '<stop offset="1" stop-color="%s"/>'
        '</linearGradient>' % tuple(p['bg']))
    add('<radialGradient id="light" cx="0.24" cy="0.1" r="0.8">'
        '<stop offset="0" stop-color="%s" stop-opacity="%s"/>'
        '<stop offset="0.45" stop-color="%s" stop-opacity="%s"/>'
        '<stop offset="1" stop-color="%s" stop-opacity="0"/>'
        '</radialGradient>' % (p['light'][0], p['light'][1],
                                p['light'][0], p['light'][1] * 0.24,
                                p['light'][0]))
    add('<radialGradient id="vig" cx="0.5" cy="0.4" r="0.78">'
        '<stop offset="0.4" stop-color="%s" stop-opacity="0"/>'
        '<stop offset="1" stop-color="%s" stop-opacity="%s"/>'
        '</radialGradient>' % (p['vig'][0], p['vig'][0], p['vig'][1]))
    # 玻璃卡片填充
    add('<linearGradient id="glass" x1="0.15" y1="0" x2="0.85" y2="1">'
        '<stop offset="0" stop-color="#FFFFFF" stop-opacity="%s"/>'
        '<stop offset="0.42" stop-color="#FFFFFF" stop-opacity="%s"/>'
        '<stop offset="1" stop-color="#EAF0FF" stop-opacity="%s"/>'
        '</linearGradient>' % (p['glass'][1], p['glass'][1] * 0.72, p['glass'][1] * 0.52))
    # 玻璃折射描边：左上亮 / 右下暗
    add('<linearGradient id="edge" x1="0.05" y1="0" x2="0.95" y2="1">'
        '<stop offset="0" stop-color="#FFFFFF" stop-opacity="0.95"/>'
        '<stop offset="0.38" stop-color="#FFFFFF" stop-opacity="0.42"/>'
        '<stop offset="1" stop-color="#FFFFFF" stop-opacity="0.22"/>'
        '</linearGradient>')
    # 卡片内左上柔光
    add('<radialGradient id="sheen" cx="0.28" cy="0.2" r="0.66">'
        '<stop offset="0" stop-color="#FFFFFF" stop-opacity="%s"/>'
        '<stop offset="1" stop-color="#FFFFFF" stop-opacity="0"/>'
        '</radialGradient>' % p['sheen'][1])
    # Anki 蓝紫卡面
    add('<linearGradient id="tile" x1="0.15" y1="0" x2="0.85" y2="1">'
        '<stop offset="0" stop-color="%s"/>'
        '<stop offset="0.5" stop-color="%s"/>'
        '<stop offset="1" stop-color="%s"/>'
        '</linearGradient>' % tuple(p['tile']))
    # 卡面高光
    add('<radialGradient id="tileHi" cx="0.3" cy="0.22" r="0.72">'
        '<stop offset="0" stop-color="#FFFFFF" stop-opacity="0.42"/>'
        '<stop offset="1" stop-color="#FFFFFF" stop-opacity="0"/>'
        '</radialGradient>')
    # 牌组树符号
    add('<linearGradient id="glyph" x1="0.2" y1="0" x2="0.8" y2="1">'
        '<stop offset="0" stop-color="%s"/>'
        '<stop offset="0.55" stop-color="%s"/>'
        '<stop offset="1" stop-color="%s"/>'
        '</linearGradient>' % tuple(p['glyph']))
    add('<radialGradient id="halo" cx="0.5" cy="0.5" r="0.5">'
        '<stop offset="0" stop-color="%s" stop-opacity="%s"/>'
        '<stop offset="0.55" stop-color="%s" stop-opacity="%s"/>'
        '<stop offset="1" stop-color="%s" stop-opacity="0"/>'
        '</radialGradient>' % (p['halo'][0], p['halo'][1],
                                p['halo'][0], p['halo'][1] * 0.34,
                                p['halo'][0]))
    add('<linearGradient id="link" gradientUnits="userSpaceOnUse" '
        'x1="512" y1="560" x2="512" y2="628">'
        '<stop offset="0" stop-color="%s" stop-opacity="%s"/>'
        '<stop offset="1" stop-color="%s" stop-opacity="%s"/>'
        '</linearGradient>' % (p['link'][0], p['link_op'][0],
                                p['link'][1], p['link_op'][1]))

    add('<filter id="blur30" x="-70%" y="-70%" width="240%" height="240%">'
        '<feGaussianBlur stdDeviation="30"/></filter>')
    add('<filter id="blur18" x="-80%" y="-80%" width="260%" height="260%">'
        '<feGaussianBlur stdDeviation="18"/></filter>')
    add('<filter id="blur8" x="-60%" y="-60%" width="220%" height="220%">'
        '<feGaussianBlur stdDeviation="8"/></filter>')
    add('<filter id="blur3" x="-40%" y="-40%" width="180%" height="180%">'
        '<feGaussianBlur stdDeviation="3"/></filter>')
    add('<filter id="drop" x="-45%%" y="-45%%" width="190%%" height="200%%">'
        '<feDropShadow dx="0" dy="26" stdDeviation="24" '
        'flood-color="%s" flood-opacity="%s"/></filter>' % p['shadow'])
    add('<filter id="dropS" x="-70%%" y="-70%%" width="240%%" height="250%%">'
        '<feDropShadow dx="0" dy="12" stdDeviation="14" '
        'flood-color="%s" flood-opacity="%s"/></filter>' % p['shadow'])
    add('</defs>')

    # ---- 背景场 ----
    bg_path = squircle(512, 512, BG_A * 2, BG_A * 2)
    add('<path d="%s" fill="url(#bg)"/>' % bg_path)
    add('<g clip-path="url(#clip)">')
    add('</g>')
    add('<clipPath id="clip"><path d="%s"/></clipPath>' % bg_path)
    add('<g clip-path="url(#clip)">')
    add('<path d="%s" fill="url(#light)"/>' % bg_path)
    add('<ellipse cx="250" cy="190" rx="290" ry="260" fill="%s" opacity="%s" filter="url(#blur30)"/>'
        % p['field_hi'])
    add('<ellipse cx="800" cy="830" rx="310" ry="290" fill="%s" opacity="%s" filter="url(#blur30)"/>'
        % p['field_lo'])
    add('<ellipse cx="520" cy="480" rx="340" ry="310" fill="%s" opacity="%s" filter="url(#blur30)"/>'
        % p['field_ct'])
    # 参考图里的「丝绸」玻璃飘带：两条斜向柔光带
    add('<g filter="url(#blur30)">')
    add('<path d="M -140,120 C 200,300 520,60 1180,250 L 1180,400 C 560,220 260,440 -140,270 Z" '
        'fill="#FFFFFF" opacity="0.13"/>')
    add('<path d="M -140,820 C 280,650 660,880 1180,690 L 1180,840 C 680,1010 320,790 -140,960 Z" '
        'fill="#FFFFFF" opacity="0.10"/>')
    add('</g>')
    add('<g filter="url(#blur30)">')
    add('<path d="M 120,-60 C 340,180 180,420 40,720 L -80,700 C 60,420 220,180 20,-60 Z" '
        'fill="#FFFFFF" opacity="0.07"/>')
    add('</g>')
    # 星光点
    add('<g fill="%s" opacity="%s">' % (p['bokeh'][0], p['bokeh'][1]))
    for (bx, by, br) in [(196, 236, 4.5), (842, 300, 3.6), (742, 806, 4.0),
                          (250, 700, 3.0), (884, 596, 3.2), (128, 452, 2.8),
                          (818, 148, 2.6), (388, 138, 3.0)]:
        add('<circle cx="%d" cy="%d" r="%s"/>' % (bx, by, br))
    add('</g>')
    add('<path d="%s" fill="url(#vig)"/>' % bg_path)
    add('</g>')
    # 容器边缘描边
    add('<path d="%s" fill="none" stroke="#FFFFFF" stroke-opacity="%s" stroke-width="4" '
        'clip-path="url(#clip)"/>' % (bg_path, p['rim']))

    # ---- 后方两张扇形卡片 ----
    for (cx, cy, rot, w, h, op, bl) in cards[:2]:
        add('<g transform="rotate(%.1f %.1f %.1f)" opacity="%.2f">' % (rot, cx, cy, op))
        if bl:
            add('<g filter="url(#blur3)">')
        add('<path d="%s" fill="url(#glass)" filter="url(#drop)"/>'
            % rr_path(cx - w / 2, cy - h / 2, w, h, cr))
        add('<path d="%s" fill="none" stroke="url(#edge)" stroke-width="3.5" '
            'filter="url(#dropS)"/>' % rr_path(cx - w / 2, cy - h / 2, w, h, cr))
        if bl:
            add('</g>')
        add('</g>')

    # ---- 前景卡片 ----
    cx, cy, rot, w, h, op, bl = cards[2]
    add('<g transform="rotate(%.1f %.1f %.1f)">' % (rot, cx, cy))
    add('<path d="%s" fill="url(#glass)" filter="url(#drop)"/>'
        % rr_path(cx - w / 2, cy - h / 2, w, h, cr))
    add('<path d="%s" fill="none" stroke="url(#edge)" stroke-width="4" filter="url(#dropS)"/>'
        % rr_path(cx - w / 2, cy - h / 2, w, h, cr))
    # 卡片左上柔光 + 斜向反射带
    add('<clipPath id="cardClip"><path d="%s"/></clipPath>'
        % rr_path(cx - w / 2, cy - h / 2, w, h, cr))
    add('<g clip-path="url(#cardClip)">')
    add('<path d="%s" fill="url(#sheen)"/>' % rr_path(cx - w / 2, cy - h / 2, w, h, cr))
    # 单条斜向镜面高光（贴合卡片左上到右下的一条带）
    add('<g filter="url(#blur18)" opacity="0.55">')
    add('<path d="M %.1f,%.1f L %.1f,%.1f L %.1f,%.1f L %.1f,%.1f Z" fill="#FFFFFF" '
        'opacity="0.30"/>' % (
            cx - 250, cy - 60, cx - 170, cy - 300,
            cx + 40, cy - 300, cx - 40, cy - 60))
    add('</g>')
    add('</g>')
    add('</g>')

    # ---- Anki 蓝紫卡面 ----
    tile_d = squircle(tile_cx, tile_cy, tile_w, tile_w)
    add('<g transform="rotate(-8.0 %.1f %.1f)">' % (tile_cx, tile_cy))
    # 辉光
    add('<g opacity="0.5" filter="url(#blur18)">')
    add('<ellipse cx="%f" cy="%f" rx="180" ry="175" fill="url(#halo)"/>' % (tile_cx, tile_cy))
    add('</g>')
    add('<path d="%s" fill="url(#tile)" filter="url(#drop)"/>' % tile_d)
    add('<path d="%s" fill="url(#tileHi)"/>' % tile_d)
    add('<path d="%s" fill="none" stroke="#FFFFFF" stroke-opacity="0.34" stroke-width="3"/>' % tile_d)

    # 卡面上的组织树：主牌组（叠卡符号）→ 横向主干 → 三个子牌组（单卡）
    gcx, gcy = tile_cx, tile_cy - 34.0
    sw, sh = 70.0, 82.0          # 单张卡尺寸
    sr = 14.0                    # 卡片圆角
    stack = [(-13.0, -14.0, 0.45), (-7.0, -7.0, 0.68)]   # 叠卡后两层，向左上叠

    nw, nh = 30.0, 36.0
    rail_y = gcy + sh * 0.5 + 10.0
    node_cy = rail_y + 26.0
    nodes = [(tile_cx - 56.0, node_cy), (tile_cx, node_cy), (tile_cx + 56.0, node_cy)]

    # 主牌组 = 两张叠放的卡片
    for (dx, dy, op) in stack:
        add('<path d="%s" fill="#FFFFFF" opacity="%.2f"/>'
            % (rr_path(gcx + dx - sw / 2, gcy + dy - sh / 2, sw, sh, sr), op))
    # 主牌组前卡：白色 + 蓝色条目镂空（= 一张 Anki 卡正面）
    add('<mask id="hubCut2">')
    add('<path d="%s" fill="#FFFFFF"/>' % rr_path(gcx - sw / 2, gcy - sh / 2, sw, sh, sr))
    for i2, wline in enumerate([40.0, 40.0, 26.0]):
        y = gcy - 14 + i2 * 13
        add('<path d="%s" fill="#000000"/>' % rr_path(gcx - wline / 2, y, wline, 4.6, 2.3))
    add('</mask>')
    add('<path d="%s" fill="url(#glyph)" mask="url(#hubCut2)"/>'
        % rr_path(gcx - sw / 2, gcy - sh / 2, sw, sh, sr))

    # 竖直主干 + 横向主干 + 三条下垂
    add('<g fill="none" stroke="#FFFFFF" stroke-width="6.5" stroke-linecap="round">')
    add('<path d="M %.1f,%.1f L %.1f,%.1f"/>' % (gcx, gcy + sh * 0.5, gcx, rail_y))
    add('<path d="M %.1f,%.1f L %.1f,%.1f"/>' % (nodes[0][0], rail_y, nodes[2][0], rail_y))
    for nx, _ in nodes:
        add('<path d="M %.1f,%.1f L %.1f,%.1f"/>' % (nx, rail_y, nx, node_cy - nh * 0.5))
    add('</g>')
    # 三个子牌组 = 单张卡
    for nx, ny in nodes:
        add('<path d="%s" fill="url(#glyph)"/>'
            % rr_path(nx - nw / 2, ny - nh / 2, nw, nh, sr * 0.55))

    add('</g>')
    add('</svg>')
    return "\n".join(s)


def build_tree(p):
    """构图：中央枢纽牌组 + 三个子牌组的组织树。"""
    s = []
    add = s.append

    hub_cx, hub_cy, hub_w = 512.0, 386.0, 296.0
    node_w = 112.0
    node_cy = 748.0
    nodes = [(300.0, node_cy), (512.0, node_cy), (724.0, node_cy)]

    hub_d = squircle(hub_cx, hub_cy, hub_w, hub_w)
    node_ds = [squircle(nx, ny, node_w, node_w) for nx, ny in nodes]

    add('<svg xmlns="http://www.w3.org/2000/svg" width="1024" height="1024" '
        'viewBox="0 0 1024 1024">')
    add('<defs>')
    add('<linearGradient id="bg" x1="0.1" y1="0" x2="0.92" y2="1">'
        '<stop offset="0" stop-color="%s"/>'
        '<stop offset="0.5" stop-color="%s"/>'
        '<stop offset="1" stop-color="%s"/>'
        '</linearGradient>' % tuple(p['bg']))
    add('<radialGradient id="light" cx="0.24" cy="0.1" r="0.8">'
        '<stop offset="0" stop-color="%s" stop-opacity="%s"/>'
        '<stop offset="0.45" stop-color="%s" stop-opacity="%s"/>'
        '<stop offset="1" stop-color="%s" stop-opacity="0"/>'
        '</radialGradient>' % (p['light'][0], p['light'][1],
                                p['light'][0], p['light'][1] * 0.22,
                                p['light'][0]))
    add('<radialGradient id="vig" cx="0.5" cy="0.4" r="0.75">'
        '<stop offset="0.4" stop-color="%s" stop-opacity="0"/>'
        '<stop offset="1" stop-color="%s" stop-opacity="%s"/>'
        '</radialGradient>' % (p['vig'][0], p['vig'][0], p['vig'][1]))
    add('<linearGradient id="glyph" x1="0.2" y1="0" x2="0.8" y2="1">'
        '<stop offset="0" stop-color="%s"/>'
        '<stop offset="0.55" stop-color="%s"/>'
        '<stop offset="1" stop-color="%s"/>'
        '</linearGradient>' % tuple(p['glyph']))
    add('<radialGradient id="halo" cx="0.5" cy="0.5" r="0.5">'
        '<stop offset="0" stop-color="%s" stop-opacity="%s"/>'
        '<stop offset="0.55" stop-color="%s" stop-opacity="%s"/>'
        '<stop offset="1" stop-color="%s" stop-opacity="0"/>'
        '</radialGradient>' % (p['halo'][0], p['halo'][1],
                                p['halo'][0], p['halo'][1] * 0.34,
                                p['halo'][0]))
    add('<linearGradient id="link" gradientUnits="userSpaceOnUse" '
        'x1="512" y1="530" x2="512" y2="700">'
        '<stop offset="0" stop-color="%s" stop-opacity="%s"/>'
        '<stop offset="1" stop-color="%s" stop-opacity="%s"/>'
        '</linearGradient>' % (p['link'][0], p['link_op'][0],
                                p['link'][1], p['link_op'][1]))
    add('<radialGradient id="sheen" cx="0.3" cy="0.22" r="0.62">'
        '<stop offset="0" stop-color="#FFFFFF" stop-opacity="%s"/>'
        '<stop offset="1" stop-color="#FFFFFF" stop-opacity="0"/>'
        '</radialGradient>' % p['sheen'][1])
    add('<filter id="blur30" x="-70%%" y="-70%%" width="240%%" height="240%%">'
        '<feGaussianBlur stdDeviation="30"/></filter>')
    add('<filter id="blur18" x="-80%%" y="-80%%" width="260%%" height="260%%">'
        '<feGaussianBlur stdDeviation="18"/></filter>')
    add('<filter id="blur10" x="-80%%" y="-80%%" width="260%%" height="260%%">'
        '<feGaussianBlur stdDeviation="10"/></filter>')
    add('<filter id="drop" x="-45%%" y="-45%%" width="190%%" height="200%%">'
        '<feDropShadow dx="0" dy="24" stdDeviation="24" '
        'flood-color="%s" flood-opacity="%s"/></filter>' % p['shadow'])
    add('<filter id="dropS" x="-70%%" y="-70%%" width="240%%" height="250%%">'
        '<feDropShadow dx="0" dy="10" stdDeviation="12" '
        'flood-color="%s" flood-opacity="%s"/></filter>' % p['shadow'])
    add('<mask id="hubCut">')
    add('<path d="%s" fill="#FFFFFF"/>' % hub_d)
    lh = 15.0
    for i, wline in enumerate([150.0, 150.0, 104.0]):
        y = hub_cy - 46 + i * 46
        add('<path d="%s" fill="#000000"/>' % rr_path(hub_cx - wline / 2, y, wline, lh, lh / 2))
    add('</mask>')
    add('<clipPath id="hubClip"><path d="%s"/></clipPath>' % hub_d)
    add('<clipPath id="clip"><path d="%s"/></clipPath>' % squircle(512, 512, BG_A * 2, BG_A * 2))
    add('</defs>')

    bg_path = squircle(512, 512, BG_A * 2, BG_A * 2)
    add('<path d="%s" fill="url(#bg)"/>' % bg_path)
    add('<g clip-path="url(#clip)">')
    add('<path d="%s" fill="url(#light)"/>' % bg_path)
    add('<ellipse cx="270" cy="210" rx="270" ry="250" fill="%s" opacity="%s" filter="url(#blur30)"/>'
        % p['field_hi'])
    add('<ellipse cx="790" cy="820" rx="300" ry="280" fill="%s" opacity="%s" filter="url(#blur30)"/>'
        % p['field_lo'])
    add('<ellipse cx="512" cy="470" rx="330" ry="300" fill="%s" opacity="%s" filter="url(#blur30)"/>'
        % p['field_ct'])
    add('<path d="%s" fill="url(#vig)"/>' % bg_path)
    add('</g>')
    add('<path d="%s" fill="none" stroke="#FFFFFF" stroke-opacity="%s" stroke-width="4" '
        'clip-path="url(#clip)"/>' % (bg_path, p['rim']))

    add('<g opacity="0.55" filter="url(#blur18)">')
    add('<ellipse cx="%f" cy="%f" rx="240" ry="230" fill="url(#halo)"/>' % (hub_cx, hub_cy))
    add('</g>')

    trunk_top = hub_cy + hub_w * 0.5 + 6
    add('<g fill="none" stroke="url(#link)" stroke-linecap="round">')
    for nx, _ in nodes:
        d = ("M %.1f,%.1f C %.1f,%.1f %.1f,%.1f %.1f,%.1f" % (
            hub_cx, trunk_top,
            hub_cx, trunk_top + 54,
            nx, node_cy - node_w * 0.5 - 96,
            nx, node_cy - node_w * 0.5 - 2))
        add('<path d="%s" stroke-width="16" opacity="0.5" filter="url(#blur10)"/>' % d)
        add('<path d="%s" stroke-width="8.5"/>' % d)
    add('</g>')

    for nd in node_ds:
        add('<g filter="url(#dropS)">')
        add('<path d="%s" fill="url(#glyph)"/>' % nd)
        add('</g>')

    add('<g filter="url(#drop)">')
    add('<path d="%s" fill="url(#glyph)" mask="url(#hubCut)"/>' % hub_d)
    add('</g>')
    add('<g clip-path="url(#hubClip)">')
    add('<path d="%s" fill="url(#sheen)"/>' % hub_d)
    add('</g>')
    add('<g clip-path="url(#hubClip)" opacity="%s" filter="url(#blur10)">' % (
        0.45 if p['glyph_dark'] else 0.55))
    add('<path d="M %.1f,%.1f L %.1f,%.1f L %.1f,%.1f L %.1f,%.1f Z" '
        'fill="#FFFFFF" opacity="0.18"/>' % (
            hub_cx - 210, hub_cy - 60, hub_cx - 120, hub_cy - 190,
            hub_cx + 210, hub_cy + 40, hub_cx + 120, hub_cy + 170))
    add('</g>')
    add('<path d="M %.1f,%.1f A %.1f,%.1f 0 0 1 %.1f,%.1f" fill="none" '
        'stroke="%s" stroke-opacity="%s" stroke-width="6" stroke-linecap="round"/>' % (
            hub_cx - hub_w * 0.38, hub_cy - hub_w * 0.30, hub_w * 0.40, hub_w * 0.40,
            hub_cx + hub_w * 0.02, hub_cy - hub_w * 0.49, p['arc'][0], p['arc'][1]))

    add('</svg>')
    return "\n".join(s)


def build_silk(p):
    """构图：丝绸蓝紫底 + 三张真磨砂玻璃卡扇形叠放 + 浮雕 Anki 蓝紫瓦片。

    3D 关键：
    - 玻璃卡不是半透明填充，而是在卡内采样「模糊后的背景」（真磨砂）
    - 每张卡有挤出厚度（背面偏移副本 + 底部暗边）
    - 边缘折射高光、内阴影、左上镜面反射
    """
    s = []
    add = s.append

    # 卡片几何：(中心x, 中心y, 边长, 旋转角, 斜切量)
    # (中心x, 中心y, 宽, 高, 旋转角, 斜切量)
    cards = [
        (640.0, 412.0, 262.0, 334.0, 18.0, 13.0),
        (368.0, 462.0, 236.0, 300.0, -22.0, -14.0),
        (514.0, 570.0, 300.0, 382.0, -7.0, 5.0),
    ]

    def bg_field(add):
        """背景内部的色彩场（供玻璃采样 + 直接显示）。"""
        add('<ellipse cx="250" cy="170" rx="330" ry="290" fill="#EAF4FF" opacity="0.62" filter="url(#blur30)"/>')
        add('<ellipse cx="800" cy="830" rx="340" ry="310" fill="#9B4FC6" opacity="0.60" filter="url(#blur30)"/>')
        add('<ellipse cx="520" cy="470" rx="360" ry="330" fill="#6FA8E8" opacity="0.34" filter="url(#blur30)"/>')
        # 丝绸飘带
        add('<g filter="url(#blur18)">')
        add('<path d="M -140,90 C 240,300 520,40 1180,220 L 1180,360 C 560,200 260,470 -140,260 Z" '
            'fill="#DCF0FF" opacity="0.40"/>')
        add('<path d="M -140,900 C 300,700 640,940 1180,720 L 1180,880 C 680,1080 320,830 -140,1030 Z" '
            'fill="#C9B8F0" opacity="0.34"/>')
        add('</g>')
        add('<g filter="url(#blur30)">')
        add('<path d="M 80,-80 C 340,180 190,430 30,760 L -110,720 C 40,420 210,180 -10,-80 Z" '
            'fill="#FFFFFF" opacity="0.22"/>')
        add('</g>')
        add('<ellipse cx="700" cy="300" rx="220" ry="180" fill="#8FB8F0" opacity="0.22" filter="url(#blur30)"/>')

    add('<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" '
        'width="1024" height="1024" viewBox="0 0 1024 1024">')
    add('<defs>')
    add('<linearGradient id="bg" x1="0.08" y1="0" x2="0.94" y2="1">'
        '<stop offset="0" stop-color="%s"/>'
        '<stop offset="0.48" stop-color="%s"/>'
        '<stop offset="1" stop-color="%s"/>'
        '</linearGradient>' % tuple(p['bg']))
    add('<radialGradient id="light" cx="0.18" cy="0.08" r="0.85">'
        '<stop offset="0" stop-color="#FFFFFF" stop-opacity="0.95"/>'
        '<stop offset="0.35" stop-color="#FFFFFF" stop-opacity="0.30"/>'
        '<stop offset="1" stop-color="#FFFFFF" stop-opacity="0"/>'
        '</radialGradient>')
    add('<radialGradient id="vig" cx="0.5" cy="0.42" r="0.8">'
        '<stop offset="0.35" stop-color="#0E1A58" stop-opacity="0"/>'
        '<stop offset="1" stop-color="#0E1A58" stop-opacity="0.42"/>'
        '</radialGradient>')
    # 磨砂玻璃的乳白覆层
    add('<linearGradient id="milk" x1="0.12" y1="0" x2="0.9" y2="1">'
        '<stop offset="0" stop-color="#FFFFFF" stop-opacity="0.88"/>'
        '<stop offset="0.42" stop-color="#F6F9FF" stop-opacity="0.76"/>'
        '<stop offset="1" stop-color="#DCE8FA" stop-opacity="0.66"/>'
        '</linearGradient>')
    # 折射边缘：左上强亮 / 右下弱暗
    add('<linearGradient id="rim" x1="0.05" y1="0" x2="0.95" y2="1">'
        '<stop offset="0" stop-color="#FFFFFF" stop-opacity="0.95"/>'
        '<stop offset="0.35" stop-color="#FFFFFF" stop-opacity="0.45"/>'
        '<stop offset="0.75" stop-color="#A8C4F0" stop-opacity="0.30"/>'
        '<stop offset="1" stop-color="#6E8AD0" stop-opacity="0.22"/>'
        '</linearGradient>')
    # 挤出背面（厚度）
    add('<linearGradient id="edge" x1="0.2" y1="0" x2="0.9" y2="1">'
        '<stop offset="0" stop-color="#C9DCF8" stop-opacity="0.55"/>'
        '<stop offset="1" stop-color="#4E68C0" stop-opacity="0.50"/>'
        '</linearGradient>')
    # 镜面反射
    add('<radialGradient id="spec" cx="0.3" cy="0.16" r="0.55">'
        '<stop offset="0" stop-color="#FFFFFF" stop-opacity="0.85"/>'
        '<stop offset="1" stop-color="#FFFFFF" stop-opacity="0"/>'
        '</radialGradient>')
    # 瓦片（Anki 蓝紫）
    add('<linearGradient id="tile" x1="0.15" y1="0" x2="0.85" y2="1">'
        '<stop offset="0" stop-color="#8FB4F2"/>'
        '<stop offset="0.5" stop-color="#5873DC"/>'
        '<stop offset="1" stop-color="#3C4FB4"/>'
        '</linearGradient>')
    add('<radialGradient id="tileHi" cx="0.3" cy="0.2" r="0.75">'
        '<stop offset="0" stop-color="#FFFFFF" stop-opacity="0.38"/>'
        '<stop offset="1" stop-color="#FFFFFF" stop-opacity="0"/>'
        '</radialGradient>')
    add('<linearGradient id="glyph" x1="0.2" y1="0" x2="0.8" y2="1">'
        '<stop offset="0" stop-color="#FFFFFF"/>'
        '<stop offset="1" stop-color="#E2EAFA"/>'
        '</linearGradient>')
    add('<filter id="blur30" x="-70%%" y="-70%%" width="240%%" height="240%%">'
        '<feGaussianBlur stdDeviation="30"/></filter>')
    add('<filter id="blur18" x="-80%%" y="-80%%" width="260%%" height="260%%">'
        '<feGaussianBlur stdDeviation="18"/></filter>')
    add('<filter id="blur10" x="-80%%" y="-80%%" width="260%%" height="260%%">'
        '<feGaussianBlur stdDeviation="10"/></filter>')
    add('<filter id="frost" x="-25%%" y="-25%%" width="150%%" height="150%%">'
        '<feGaussianBlur stdDeviation="22"/>'
        '<feColorMatrix type="saturate" values="1.35"/>'
        '</filter>')
    add('<filter id="drop" x="-45%%" y="-45%%" width="190%%" height="200%%">'
        '<feDropShadow dx="0" dy="26" stdDeviation="26" '
        'flood-color="#0E1750" flood-opacity="0.50"/></filter>')
    add('<filter id="dropS" x="-60%%" y="-60%%" width="220%%" height="230%%">'
        '<feDropShadow dx="0" dy="12" stdDeviation="14" '
        'flood-color="#0E1750" flood-opacity="0.42"/></filter>')
    add('<filter id="emboss" x="-40%%" y="-40%%" width="180%%" height="190%%">'
        '<feDropShadow dx="-2" dy="4" stdDeviation="4" '
        'flood-color="#22307A" flood-opacity="0.55"/>'
        '<feDropShadow dx="2" dy="-2" stdDeviation="3" '
        'flood-color="#FFFFFF" flood-opacity="0.35"/>'
        '</filter>')
    bg_path = squircle(512, 512, BG_A * 2, BG_A * 2)
    add('<clipPath id="clip"><path d="%s"/></clipPath>' % bg_path)
    add('<clipPath id="fieldClip"><path d="%s"/></clipPath>' % bg_path)
    # 背景色彩场定义：供玻璃卡采样
    add('<g id="silkfield">')
    bg_field(add)
    add('</g>')
    add('</defs>')

    # ---- 背景 ----
    add('<path d="%s" fill="url(#bg)"/>' % bg_path)
    add('<g clip-path="url(#clip)">')
    add('<path d="%s" fill="url(#light)"/>' % bg_path)
    add('<use xlink:href="#silkfield"/>')
    add('<path d="%s" fill="url(#vig)"/>' % bg_path)
    # 星点
    add('<g fill="#FFFFFF" opacity="0.55">')
    for (bx, by, br) in [(196, 226, 3.2), (846, 286, 2.8), (742, 810, 3.0),
                          (232, 706, 2.4), (886, 596, 2.6), (128, 452, 2.2),
                          (812, 148, 2.2), (392, 128, 2.4), (648, 902, 2.0)]:
        add('<circle cx="%d" cy="%d" r="%s"/>' % (bx, by, br))
    add('</g>')
    add('</g>')
    add('<path d="%s" fill="none" stroke="#FFFFFF" stroke-opacity="0.28" stroke-width="4" '
        'clip-path="url(#clip)"/>' % bg_path)

    # ---- 三张玻璃卡 ----
    for idx, (cx, cy, cw_, ch_, rot, sk) in enumerate(cards):
        card_path = squircle(0, 0, cw_, ch_, n=4.6)
        cid = 'card%d' % idx
        add('<clipPath id="%s"><path d="%s"/></clipPath>' % (cid, card_path))
        add('<g transform="translate(%.1f %.1f) rotate(%.1f) skewX(%.1f)">' % (cx, cy, rot, sk))
        # 投影
        add('<path d="%s" transform="translate(6 16)" fill="#0E1750" opacity="0.30" filter="url(#blur10)"/>'
            % card_path)
        # 挤出厚度：背面偏移副本
        add('<path d="%s" transform="translate(11 15)" fill="url(#edge)"/>' % card_path)
        # 磨砂玻璃：卡内采样模糊背景 + 乳白覆层
        add('<g clip-path="url(#%s)">' % cid)
        add('<g filter="url(#frost)"><use xlink:href="#silkfield"/></g>')
        add('<path d="%s" fill="url(#milk)"/>' % card_path)
        add('<path d="%s" fill="url(#spec)"/>' % card_path)
        add('</g>')
        # 内阴影（右下）
        add('<path d="%s" fill="none" stroke="#3E56B0" stroke-opacity="0.28" stroke-width="10" '
            'stroke-linejoin="round" filter="url(#blur10)" transform="translate(4 6)"/>' % card_path)
        # 折射边缘高光
        add('<path d="%s" fill="none" stroke="url(#rim)" stroke-width="4" filter="url(#dropS)"/>' % card_path)
        add('</g>')

    # ---- 前景卡上的 Anki 蓝紫瓦片（浮起）----
    fcx, fcy, fcw, fch, frot, fsk = cards[2]
    tile_sz = 196.0
    add('<g transform="translate(%.1f %.1f) rotate(%.1f) skewX(%.1f)">' % (fcx, fcy - 18, frot, fsk))
    tile_path = squircle(0, 0, tile_sz, tile_sz, n=4.2)
    add('<path d="%s" transform="translate(7 10)" fill="#1B2768" opacity="0.45" filter="url(#blur10)"/>' % tile_path)
    add('<path d="%s" fill="url(#tile)" filter="url(#drop)"/>' % tile_path)
    add('<path d="%s" fill="url(#tileHi)"/>' % tile_path)
    add('<path d="%s" fill="none" stroke="#FFFFFF" stroke-opacity="0.34" stroke-width="3"/>' % tile_path)
    # 瓦片上的浮雕符号：一叠扇形卡片
    add('<g filter="url(#emboss)">')
    # Anki 心形徽标抽象版：双圆瓣 + 下方独立小圆点，立体浮雕
    add('<path d="M -6,-26 C -6,-52 18,-66 34,-52 C 50,-66 74,-52 74,-26 '
        'C 74,-2 44,14 34,24 C 24,14 -6,-2 -6,-26 Z" fill="url(#glyph)" '
        'stroke="#FFFFFF" stroke-width="12" stroke-linejoin="round"/>')
    add('<circle cx="34" cy="54" r="20" fill="url(#glyph)"/>')
    add('</g>')
    add('</g>')

    add('</svg>')
    return "\n".join(s)


if __name__ == "__main__":
    key = sys.argv[1] if len(sys.argv) > 1 else 'silk'
    motif = sys.argv[2] if len(sys.argv) > 2 else 'silk'
    if key not in PALETTES:
        sys.stderr.write("unknown palette: %s\n" % key)
        sys.exit(1)
    fn = {'deck': build_deck, 'tree': build_tree, 'silk': build_silk}.get(motif, build_deck)
    sys.stdout.write(fn(PALETTES[key]))
