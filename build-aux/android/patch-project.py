#!/usr/bin/env python3
"""Adds the Java part of Paper Plane to the Gradle project of the APK.

`pixiewood generate` writes a manifest with the activity of GTK only. This
adds what the notifications need: the classes of build-aux/android/java, the
resources of build-aux/android/res, and the permissions, the service and the
receivers in the manifest. It runs after `pixiewood generate`, any number of
times.

    build-aux/android/patch-project.py
"""

import pathlib
import xml.etree.ElementTree as ET

HERE = pathlib.Path(__file__).resolve().parent
MAIN = HERE.parents[1] / ".pixiewood/android/app/src/main"
PACKAGE = "app/drey/paperplane"

ANDROID = "http://schemas.android.com/apk/res/android"
TOOLS = "http://schemas.android.com/tools"

PERMISSIONS = [
    "POST_NOTIFICATIONS",
    "FOREGROUND_SERVICE",
    "FOREGROUND_SERVICE_SPECIAL_USE",
    "RECEIVE_BOOT_COMPLETED",
]

COMPONENTS = f"""
<application xmlns:android="{ANDROID}">
  <activity android:name="app.drey.paperplane.OpenChatActivity"
      android:theme="@android:style/Theme.NoDisplay" android:exported="false"
      android:taskAffinity="" android:excludeFromRecents="true"
      android:noHistory="true"/>
  <service android:name="app.drey.paperplane.BackgroundService"
      android:exported="false" android:foregroundServiceType="specialUse">
    <property android:name="android.app.PROPERTY_SPECIAL_USE_FGS_SUBTYPE"
        android:value="Keeps the connection to Telegram to receive messages"/>
  </service>
  <receiver android:name="app.drey.paperplane.MarkReadReceiver"
      android:exported="false"/>
  <receiver android:name="app.drey.paperplane.BootReceiver"
      android:exported="false">
    <intent-filter>
      <action android:name="android.intent.action.BOOT_COMPLETED"/>
      <action android:name="android.intent.action.MY_PACKAGE_REPLACED"/>
    </intent-filter>
  </receiver>
</application>
"""


def name(element):
    return element.get(f"{{{ANDROID}}}name")


def patch_manifest(path):
    ET.register_namespace("android", ANDROID)
    ET.register_namespace("android-tools", TOOLS)
    tree = ET.parse(path)
    manifest = tree.getroot()
    application = manifest.find("application")

    present = {name(e) for e in manifest.iter("uses-permission")}
    for permission in PERMISSIONS:
        permission = f"android.permission.{permission}"
        if permission not in present:
            element = ET.Element("uses-permission", {f"{{{ANDROID}}}name": permission})
            manifest.insert(0, element)

    application.set(
        f"{{{ANDROID}}}name", "app.drey.paperplane.PaperPlaneApplication"
    )
    components = ET.fromstring(COMPONENTS)
    ours = {name(e) for e in components}
    for element in [e for e in application if name(e) in ours]:
        application.remove(element)
    application.extend(components)

    ET.indent(tree)
    tree.write(path, encoding="utf-8", xml_declaration=True)


def link(target, path):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.unlink(missing_ok=True)
    path.symlink_to(target)


def main():
    manifest = MAIN / "AndroidManifest.xml"
    if not manifest.exists():
        raise SystemExit(f"{manifest} is missing, run pixiewood generate first")

    patch_manifest(manifest)
    link(HERE / "java" / PACKAGE, MAIN / "java" / PACKAGE)
    for resource in (HERE / "res").glob("*/*.xml"):
        link(resource, MAIN / "res" / resource.parent.name / resource.name)
    print("The Java part of Paper Plane is in the Gradle project")


if __name__ == "__main__":
    main()
