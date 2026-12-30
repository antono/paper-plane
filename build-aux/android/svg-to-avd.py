#!/usr/bin/env python3
"""Converts an icon of data/icons to a layer of the adaptive launcher icon.

pixiewood converts SVG files with a tool of Android Studio; this does the
same for the simple SVG of the icons of the application (paths, groups with
a fill, linear gradients), without it, so the launcher shows the icon of the
desktop. The icon is centred on the canvas of 108 dp of adaptive icons, at a
size that keeps it in the zone the launchers do not mask.

    build-aux/android/svg-to-avd.py data/icons/app.drey.PaperPlane.svg \
        64 > build-aux/android/icon-foreground.xml
    build-aux/android/svg-to-avd.py --color '#FFFFFF' \
        data/icons/app.drey.PaperPlane-symbolic.svg 40 \
        > build-aux/android/icon-monochrome.xml

The second argument is the size the view box of the icon takes, in dp.
"""

import argparse
import re
import sys
import xml.etree.ElementTree as ET
from xml.sax.saxutils import quoteattr

SVG = "{http://www.w3.org/2000/svg}"
CANVAS = 108


def color(value):
    """An Android color from an SVG one: #rgb or #rrggbb."""
    value = value.strip()
    if re.fullmatch(r"#[0-9a-fA-F]{3}", value):
        value = "#" + "".join(c * 2 for c in value[1:])
    if not re.fullmatch(r"#[0-9a-fA-F]{6}", value):
        sys.exit(f"unsupported color: {value}")
    return value.upper()


def gradients(root):
    found = {}
    for gradient in root.iter(SVG + "linearGradient"):
        if gradient.get("gradientUnits") != "userSpaceOnUse":
            sys.exit("only gradients in userSpaceOnUse are supported")
        stops = []
        for stop in gradient.iter(SVG + "stop"):
            stops.append((stop.get("offset"), color(stop.get("stop-color"))))
        found[gradient.get("id")] = (
            {k: gradient.get(k) for k in ("x1", "y1", "x2", "y2")},
            stops,
        )
    return found


def paths(element, fill, out):
    """The paths under an element, with the fill they inherit."""
    for child in element:
        child_fill = child.get("fill", fill)
        if child.tag == SVG + "g":
            if child.get("transform"):
                sys.exit("transforms are not supported")
            paths(child, child_fill, out)
        elif child.tag == SVG + "path":
            if child.get("transform"):
                sys.exit("transforms are not supported")
            out.append((child.get("d"), child_fill, child.get("fill-rule")))
        elif child.tag in (SVG + "linearGradient", SVG + "defs"):
            pass
        else:
            sys.exit(f"unsupported element: {child.tag}")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("svg")
    parser.add_argument("size", type=float)
    parser.add_argument("--color", help="draw every path in this color")
    args = parser.parse_args()

    root = ET.parse(args.svg).getroot()
    x, y, width, height = (float(v) for v in root.get("viewBox").split())
    scale = args.size / max(width, height)
    translate_x = (CANVAS - width * scale) / 2 - x * scale
    translate_y = (CANVAS - height * scale) / 2 - y * scale
    found = gradients(root)
    shapes = []
    paths(root, "#000000", shapes)

    print('<?xml version="1.0" encoding="utf-8"?>')
    print(f"<!-- Generated from {args.svg} by build-aux/android/svg-to-avd.py -->")
    print('<vector xmlns:android="http://schemas.android.com/apk/res/android"')
    print('    xmlns:aapt="http://schemas.android.com/aapt"')
    print(f'    android:width="{CANVAS}dp" android:height="{CANVAS}dp"')
    print(f'    android:viewportWidth="{CANVAS}" android:viewportHeight="{CANVAS}">')
    print(f'  <group android:translateX="{translate_x:g}" android:translateY="{translate_y:g}"')
    print(f'      android:scaleX="{scale:g}" android:scaleY="{scale:g}">')
    for d, fill, rule in shapes:
        d = " ".join(d.split())
        fill_type = ""
        if rule == "evenodd":
            fill_type = ' android:fillType="evenOdd"'
        gradient = re.fullmatch(r"url\(#(.+)\)", fill or "")
        if args.color or not gradient:
            value = color(args.color or fill)
            print(f"    <path android:fillColor=\"{value}\"{fill_type}")
            print(f"        android:pathData={quoteattr(d)}/>")
            continue
        coords, stops = found[gradient.group(1)]
        print(f"    <path{fill_type} android:pathData={quoteattr(d)}>")
        print('      <aapt:attr name="android:fillColor">')
        print('        <gradient android:type="linear"')
        print(f'            android:startX="{coords["x1"]}" android:startY="{coords["y1"]}"')
        print(f'            android:endX="{coords["x2"]}" android:endY="{coords["y2"]}">')
        for offset, stop_color in stops:
            print(f'          <item android:offset="{offset}" android:color="{stop_color}"/>')
        print("        </gradient>")
        print("      </aapt:attr>")
        print("    </path>")
    print("  </group>")
    print("</vector>")


if __name__ == "__main__":
    main()
