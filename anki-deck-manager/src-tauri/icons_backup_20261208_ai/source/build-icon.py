#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""AnkiHub 桌面端图标生成器（矢量主源）。

主题：中央枢纽牌组 + 分叉到三个子牌组的组织树 —— 对应「Anki 牌组树批量管理」。
命名 AnkiHub，视觉上以「一个中枢统管多副牌组」立意。

设计语言（Apple HIG / macOS）：
- 连续曲率超椭圆容器（squircle, n=5）
- 靛蓝→紫罗兰单色系深色场，顶部光源 + 底部暖紫辉光 + 暗角
- 前景为发光白色字形（单一视觉重心：中央枢纽）
- 用 mask 做真镂空，牌组条目在牌组瓦片上"刻"出来
- 分层景深投影 + 冷色辉光，字形与色场分离

用法：python3 build-icon.py > app-icon.svg
"""
import math
import sys

CANVAS = 1024
BG_A = 412.0          # 背景 squircle 半宽（824/2，macOS 常规留白）
N = 5.0               # 超椭圆指数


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


def rr(x, y, w, h, r):
    """普通圆角矩形（用于镂空线条等细节）。"""
    return ("M %.2f,%.2f H %.2f A %.2f,%.2f 0 0 1 %.2f,%.2f V %.2f "
            "A %.2f,%.2f 0 0 1 %.2f,%.2f H %.2f A %.2f,%.2f 0 0 1 %.2f,%.2f "
            "V %.2f A %.2f,%.2f 0 0 1 %.2f,%.2f Z") % (
        x + r, y,
        x + w - r, r, r, x + w, y + r,
        y + h - r, r, r, x + w - r, y + h,
        x + r, r, r, x, y + h - r,
        y + r, r, r, x + r, y)


def build():
    s = []
    add = s.append

    # ---- 几何布局 ----
    hub_cx, hub_cy, hub_w = 512.0, 386.0, 296.0
    node_w = 112.0
    node_cy = 748.0
    nodes = [(300.0, node_cy), (512.0, node_cy), (724.0, node_cy)]

    hub_d = squircle(hub_cx, hub_cy, hub_w, hub_w)
    node_ds = [squircle(nx, ny, node_w, node_w) for nx, ny in nodes]

    add('<svg xmlns="http://www.w3.org/2000/svg" width="1024" height="1024" '
        'viewBox="0 0 1024 1024">')
    add('<defs>')
    # 背景主渐变：靛蓝 -> 紫罗兰 -> 品紫，单色系
    add('<linearGradient id="bg" x1="0.1" y1="0" x2="0.92" y2="1">'
        '<stop offset="0" stop-color="#4153F0"/>'
        '<stop offset="0.5" stop-color="#5A3ADF"/>'
        '<stop offset="1" stop-color="#8B2CC0"/>'
        '</linearGradient>')
    # 顶部光源
    add('<radialGradient id="light" cx="0.24" cy="0.1" r="0.8">'
        '<stop offset="0" stop-color="#FFFFFF" stop-opacity="0.26"/>'
        '<stop offset="0.45" stop-color="#FFFFFF" stop-opacity="0.05"/>'
        '<stop offset="1" stop-color="#FFFFFF" stop-opacity="0"/>'
        '</radialGradient>')
    # 暗角
    add('<radialGradient id="vig" cx="0.5" cy="0.4" r="0.75">'
        '<stop offset="0.4" stop-color="#160A3C" stop-opacity="0"/>'
        '<stop offset="1" stop-color="#140833" stop-opacity="0.5"/>'
        '</radialGradient>')
    # 白色字形渐变：上亮下稍冷
    add('<linearGradient id="glyph" x1="0.2" y1="0" x2="0.8" y2="1">'
        '<stop offset="0" stop-color="#FFFFFF"/>'
        '<stop offset="0.55" stop-color="#F2F6FF"/>'
        '<stop offset="1" stop-color="#C9D6FF"/>'
        '</linearGradient>')
    # 字形辉光
    add('<radialGradient id="halo" cx="0.5" cy="0.5" r="0.5">'
        '<stop offset="0" stop-color="#BFF4FF" stop-opacity="0.85"/>'
        '<stop offset="0.55" stop-color="#8FD8FF" stop-opacity="0.28"/>'
        '<stop offset="1" stop-color="#8FD8FF" stop-opacity="0"/>'
        '</radialGradient>')
    # 连线渐变（userSpaceOnUse：垂直路径包围盒宽度为 0，objectBoundingBox 会失效）
    add('<linearGradient id="link" gradientUnits="userSpaceOnUse" '
        'x1="512" y1="530" x2="512" y2="700">'
        '<stop offset="0" stop-color="#FFFFFF" stop-opacity="0.92"/>'
        '<stop offset="1" stop-color="#BFE4FF" stop-opacity="0.5"/>'
        '</linearGradient>')
    # 枢纽瓦片内左上柔光
    add('<radialGradient id="sheen" cx="0.3" cy="0.22" r="0.62">'
        '<stop offset="0" stop-color="#FFFFFF" stop-opacity="0.55"/>'
        '<stop offset="1" stop-color="#FFFFFF" stop-opacity="0"/>'
        '</radialGradient>')

    add('<filter id="blur30" x="-70%" y="-70%" width="240%" height="240%">'
        '<feGaussianBlur stdDeviation="30"/></filter>')
    add('<filter id="blur18" x="-80%" y="-80%" width="260%" height="260%">'
        '<feGaussianBlur stdDeviation="18"/></filter>')
    add('<filter id="blur10" x="-80%" y="-80%" width="260%" height="260%">'
        '<feGaussianBlur stdDeviation="10"/></filter>')
    add('<filter id="drop" x="-45%" y="-45%" width="190%" height="200%">'
        '<feDropShadow dx="0" dy="24" stdDeviation="24" '
        'flood-color="#1B0A45" flood-opacity="0.45"/></filter>')
    add('<filter id="dropS" x="-70%" y="-70%" width="240%" height="250%">'
        '<feDropShadow dx="0" dy="10" stdDeviation="12" '
        'flood-color="#1B0A45" flood-opacity="0.4"/></filter>')
    # 镂空遮罩：中央枢纽上的牌组条目
    add('<mask id="hubCut">')
    add('<path d="%s" fill="#FFFFFF"/>' % hub_d)
    lh = 15.0
    for i, wline in enumerate([150.0, 150.0, 104.0]):
        y = hub_cy - 46 + i * 46
        add('<path d="%s" fill="#000000"/>' % rr(hub_cx - wline / 2, y, wline, lh, lh / 2))
    add('</mask>')
    add('<clipPath id="hubClip"><path d="%s"/></clipPath>' % hub_d)
    add('<clipPath id="clip"><path d="%s"/></clipPath>' % squircle(512, 512, BG_A * 2, BG_A * 2))
    add('</defs>')

    # ---- 背景场 ----
    bg_path = squircle(512, 512, BG_A * 2, BG_A * 2)
    add('<path d="%s" fill="url(#bg)"/>' % bg_path)
    add('<g clip-path="url(#clip)">')
    add('<path d="%s" fill="url(#light)"/>' % bg_path)
    # 色场辉光（冷青左上 / 暖品红右下）
    add('<ellipse cx="270" cy="210" rx="270" ry="250" fill="#59DCFF" opacity="0.22" filter="url(#blur30)"/>')
    add('<ellipse cx="790" cy="820" rx="300" ry="280" fill="#FF63D2" opacity="0.26" filter="url(#blur30)"/>')
    add('<ellipse cx="512" cy="470" rx="330" ry="300" fill="#9B6BFF" opacity="0.16" filter="url(#blur30)"/>')
    add('<path d="%s" fill="url(#vig)"/>' % bg_path)
    add('</g>')
    # 容器边缘描边：亮上缘 + 暗下缘，在浅色背景下也能立住形体
    add('<path d="%s" fill="none" stroke="#FFFFFF" stroke-opacity="0.22" stroke-width="4" '
        'clip-path="url(#clip)"/>' % bg_path)

    # ---- 字形辉光（先铺后画字形）----
    add('<g opacity="0.55" filter="url(#blur18)">')
    add('<ellipse cx="%f" cy="%f" rx="240" ry="230" fill="url(#halo)"/>' % (hub_cx, hub_cy))
    add('</g>')

    # ---- 组织树连线 ----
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

    # ---- 三个子牌组节点 ----
    for nd in node_ds:
        add('<g filter="url(#dropS)">')
        add('<path d="%s" fill="url(#glyph)"/>' % nd)
        add('</g>')

    # ---- 中央枢纽 ----
    add('<g filter="url(#drop)">')
    add('<path d="%s" fill="url(#glyph)" mask="url(#hubCut)"/>' % hub_d)
    add('</g>')
    # 玻璃厚度：左上柔光
    add('<g clip-path="url(#hubClip)">')
    add('<path d="%s" fill="url(#sheen)"/>' % hub_d)
    add('</g>')
    # 玻璃反射光带（斜向）
    add('<g clip-path="url(#hubClip)" opacity="0.5">')
    add('<path d="M %.1f,%.1f L %.1f,%.1f L %.1f,%.1f L %.1f,%.1f Z" '
        'fill="#FFFFFF" opacity="0.22"/>' % (
            hub_cx - 210, hub_cy - 60, hub_cx - 120, hub_cy - 190,
            hub_cx + 210, hub_cy + 40, hub_cx + 120, hub_cy + 170))
    add('</g>')
    # 枢纽内壁高光（左上弧），制造玻璃厚度
    add('<path d="M %.1f,%.1f A %.1f,%.1f 0 0 1 %.1f,%.1f" fill="none" '
        'stroke="#FFFFFF" stroke-opacity="0.65" stroke-width="6" stroke-linecap="round"/>' % (
            hub_cx - hub_w * 0.38, hub_cy - hub_w * 0.30, hub_w * 0.40, hub_w * 0.40,
            hub_cx + hub_w * 0.02, hub_cy - hub_w * 0.49))

    add('</svg>')
    return "\n".join(s)


if __name__ == "__main__":
    sys.stdout.write(build())
