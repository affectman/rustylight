"""Check that a built APK still has every class and method the Rust library calls by name.

R8 cannot see JNI calls. A member that only native code calls is removed or inlined unless
clients/android/app/proguard-rules.pro keeps it, and the release build then fails at run time
with NoClassDefFoundError or NoSuchMethodError while the debug build keeps working. This reads
the names from clients/android/jni/src and looks for them in the APK's DEX files with dexdump.

    python scripts/check-jni-names.py clients/android/app/build/outputs/apk/preview/*.apk
"""
import argparse
import os
import re
import subprocess
import sys
import tempfile
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
JNI_SOURCES = ROOT / "clients/android/jni/src"
# The app's classes; the platform's are not shrunk.
APP_PREFIX = "Ldev/rustylight/"
# Names the Rust code calls on platform classes (Activity, ClassLoader, Throwable, Runnable).
PLATFORM_METHODS = {"getClassLoader", "loadClass", "getMessage", "run"}

NAME = re.compile(r'jni_str!\("([^"]+)"\)')
SIGNATURE = re.compile(r'jni_sig!\("([^"]+)"\)')
LOADED_CLASS = re.compile(r'new_string\("(dev\.rustylight\.[A-Za-z0-9_.$]+)"\)')


def required_names(sources):
    """(classes, methods) the Rust code names: a class needs its (String) constructor when it
    is thrown; a method is (name, signature or None)."""
    thrown, loaded, methods = set(), set(), set()
    for text in sources:
        for match in LOADED_CLASS.finditer(text):
            loaded.add("L" + match.group(1).replace(".", "/") + ";")
        names = list(NAME.finditer(text))
        for index, match in enumerate(names):
            name = match.group(1)
            if "/" in name:
                if name.startswith("dev/rustylight/"):
                    thrown.add("L" + name + ";")
                continue
            if name in PLATFORM_METHODS:
                continue
            # The signature that follows this name, before the next name.
            end = names[index + 1].start() if index + 1 < len(names) else len(text)
            signature = SIGNATURE.search(text, match.end(), min(end, match.end() + 400))
            methods.add((name, signature.group(1) if signature else None))
    return thrown, loaded, methods


def dexdump_path():
    sdk = os.environ.get("ANDROID_HOME") or os.environ.get("ANDROID_SDK_ROOT")
    if not sdk and os.environ.get("LOCALAPPDATA"):
        sdk = os.path.join(os.environ["LOCALAPPDATA"], "Android", "Sdk")
    if not sdk:
        sys.exit("Set ANDROID_HOME to the Android SDK")
    exe = "dexdump.exe" if os.name == "nt" else "dexdump"
    tools = sorted(Path(sdk, "build-tools").glob("*/" + exe),
                   key=lambda p: [int(part) for part in re.findall(r"\d+", p.parent.name)])
    if not tools:
        sys.exit(f"No {exe} in {sdk}/build-tools")
    return tools[-1]


def app_methods(dump):
    """{class descriptor: {(name, type)}} for the app's classes in dexdump output."""
    classes, current, name = {}, None, None
    for line in dump.splitlines():
        line = line.strip()
        if line.startswith("Class descriptor"):
            descriptor = line.split("'")[1]
            current = classes.setdefault(descriptor, set()) if descriptor.startswith(APP_PREFIX) else None
        elif current is not None and line.startswith("name"):
            name = line.split("'")[1]
        elif current is not None and line.startswith("type") and name is not None:
            current.add((name, line.split("'")[1]))
            name = None
    return classes


def check(apk, dexdump, thrown, loaded, methods):
    with tempfile.TemporaryDirectory() as temp, zipfile.ZipFile(apk) as archive:
        dump = ""
        for entry in archive.namelist():
            if re.fullmatch(r"classes\d*\.dex", entry):
                path = archive.extract(entry, temp)
                dump += subprocess.run([str(dexdump), path], capture_output=True, check=True,
                                       text=True, encoding="utf-8", errors="replace").stdout
    classes = app_methods(dump)
    members = set().union(*classes.values()) if classes else set()
    problems = []
    for descriptor in sorted(thrown):
        if ("<init>", "(Ljava/lang/String;)V") not in classes.get(descriptor, set()):
            problems.append(f"{descriptor} with its (String) constructor")
    problems += [descriptor for descriptor in sorted(loaded) if descriptor not in classes]
    for name, signature in sorted(methods, key=lambda m: (m[0], m[1] or "")):
        if signature is None:
            if not any(member == name for member, _ in members):
                problems.append(f"method {name}")
        elif (name, signature) not in members:
            problems.append(f"method {name}{signature}")
    return problems


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("apks", nargs="+", type=Path)
    args = parser.parse_args()
    sources = [path.read_text(encoding="utf-8") for path in sorted(JNI_SOURCES.rglob("*.rs"))]
    thrown, loaded, methods = required_names(sources)
    dexdump = dexdump_path()
    failed = False
    for apk in args.apks:
        problems = check(apk, dexdump, thrown, loaded, methods)
        if problems:
            failed = True
            print(f"{apk.name}: missing what the native library calls by name "
                  f"(keep it in clients/android/app/proguard-rules.pro):")
            for problem in problems:
                print(f"  {problem}")
        else:
            print(f"{apk.name}: {len(thrown) + len(loaded)} classes and {len(methods)} methods "
                  "the native library calls are present")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
