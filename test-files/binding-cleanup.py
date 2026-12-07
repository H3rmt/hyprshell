import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time


def wait_for(predicate, processes):
    deadline = time.monotonic() + 25
    while time.monotonic() < deadline:
        if any(process.poll() is not None for process in processes):
            raise RuntimeError("Test compositor exited; inspect logs")
        value = predicate()
        if value:
            return value
        time.sleep(0.05)
    raise TimeoutError("Test compositor did not become ready")


def inside(args):
    assert os.environ.get("HYPRSHELL_ISOLATED_TEST") == "1"
    root = Path(args.root)
    runtime = root / "runtime"
    bundle = Path(args.weston_root)
    environment = os.environ.copy()
    environment.update(
        XDG_RUNTIME_DIR=str(runtime), XDG_CONFIG_HOME=str(root / "config"),
        XDG_DATA_HOME=str(root / "data"), XDG_CACHE_HOME=str(root / "cache"),
        HYPRLAND_NO_SD_VARS="1", HYPRLAND_NO_SD_NOTIFY="1",
        HYPRLAND_NO_CRASHREPORTER="1", AQ_BACKEND="wayland", GDK_BACKEND="wayland",
        GTK_USE_PORTAL="0", GIO_USE_VFS="local", GTK_A11Y="none", NO_AT_BRIDGE="1",
        LD_LIBRARY_PATH=f"{args.aquamarine_library}:{bundle}/usr/lib:{bundle}/usr/lib/weston",
        WESTON_DATA_DIR=str(bundle / "usr/share/weston"),
        WESTON_MODULE_MAP=";".join(f"{module.name}={module}" for module in (bundle / "usr/lib").glob("**/*.so")),
    )
    processes = []
    outputs = []

    def launch(command, name):
        output = (root / f"{name}.log").open("w")
        outputs.append(output)
        process = subprocess.Popen(command, env=environment, stdout=output, stderr=subprocess.STDOUT)
        processes.append(process)
        return process

    def ipc(*command):
        return subprocess.check_output(["hyprctl", *command], env=environment, text=True, timeout=10)

    def table():
        return json.loads(ipc("-j", "binds"))

    def evaluate(code):
        response = ipc("eval", code)
        assert response.strip() == "ok", response

    def cleanup(success=True):
        result = subprocess.run([args.probe], env=environment, capture_output=True, text=True, timeout=15)
        assert (result.returncode == 0) == success, result.stderr
        return result.stderr

    try:
        parent = launch([str(bundle / "usr/bin/weston"), "--backend=headless", "--renderer=gl", "--fake-seat",
                         "--no-config", "--shell=kiosk-shell.so", "--socket=parent-test", "--idle-time=0"], "weston")
        wait_for(lambda: (runtime / "parent-test").exists(), [parent])
        environment["WAYLAND_DISPLAY"] = "parent-test"
        (root / "hyprland.lua").write_text("hl.config({xwayland={enabled=false},animations={enabled=false}})\n")
        compositor = launch(["Hyprland", "--config", str(root / "hyprland.lua")], "hyprland")
        socket = wait_for(lambda: next((runtime / "hypr").glob("*/.socket.sock"), None), [compositor])
        environment["HYPRLAND_INSTANCE_SIGNATURE"] = socket.parent.name
        display = wait_for(lambda: next((path for path in runtime.glob("wayland-*") if path.is_socket()), None), [compositor])
        environment["WAYLAND_DISPLAY"] = display.name
        evaluate('hl.bind("SUPER + c", function() end, {description="desktop callback"})')
        baseline = table()
        owned = '{description="hyprshell-keybind: fixture"}'
        for submap in [False, True]:
            evaluate(f'hl.bind("CTRL + grave", function() end, {owned}); hl.bind("CTRL + Tab", function() end, {owned})')
            conflict = 'hl.bind("CTRL + Tab", function() end, {description="desktop collision", release=true})'
            if submap:
                conflict = f'hl.define_submap("other", function() {conflict} end)'
            evaluate(conflict)
            before = table()
            assert "shared with an unowned binding" in cleanup(False)
            assert table() == before
            evaluate('hl.unbind("CTRL + Tab"); hl.unbind("CTRL + grave")')
        evaluate(f'hl.bind("CTRL + Tab", function() end, {owned}); hl.bind("CTRL + Tab", function() end, {owned})')
        cleanup()
        assert table() == baseline
        cleanup()
        assert table() == baseline
        evaluate(f'hl.bind("CTRL + SHIFT + Tab", function() end, {owned}); hl.bind("Control_L", function() end, {owned}); hl.bind("Control_R", function() end, {owned})')
        cleanup()
        assert table() == baseline
        evaluate('hl.bind("CTRL + F6", function() end, {description="untracked old binding"})')
        untracked = table()
        cleanup()
        assert table() == untracked
        (root / "result.json").write_text(json.dumps({"checks": [
            "same-submap collision refused before any removal", "other-submap collision refused before any removal",
            "duplicate marked bindings removed once", "second cleanup is idempotent",
            "shift chord ordering and implicit modifier key masks handled",
            "untracked binding retained", "unrelated Lua callback identity unchanged", "no compositor reload"
        ], "baseline": baseline, "final": table()}, indent=2))
        print("Isolated binding cleanup checks passed", flush=True)
    finally:
        for process in reversed(processes):
            if process.poll() is None:
                process.terminate()
                try:
                    process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()
        for output in outputs:
            output.close()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--probe", required=True)
    parser.add_argument("--weston-root", required=True)
    parser.add_argument("--aquamarine-library", required=True)
    parser.add_argument("--output", required=True)
    parser.add_argument("--inside", action="store_true")
    parser.add_argument("--root")
    args = parser.parse_args()
    if args.inside:
        inside(args)
        return
    with tempfile.TemporaryDirectory(prefix="hsc-") as temporary:
        root = Path(temporary)
        (root / "runtime").mkdir(mode=0o700)
        command = ["bwrap", "--ro-bind", "/", "/", "--dev", "/dev", "--dir", "/dev/dri",
                   "--dev-bind", "/dev/dri/renderD128", "/dev/dri/renderD128", "--proc", "/proc",
                   "--tmpfs", "/run", "--tmpfs", "/tmp", "--bind", temporary, temporary,
                   "--unshare-pid", "--unshare-net", "--unshare-ipc", "--unshare-uts", "--die-with-parent",
                   "--unsetenv", "HYPRLAND_INSTANCE_SIGNATURE", "--unsetenv", "WAYLAND_DISPLAY",
                   "--unsetenv", "DISPLAY", "--unsetenv", "DBUS_SESSION_BUS_ADDRESS", "--unsetenv", "GSK_RENDERER",
                   "--setenv", "XDG_RUNTIME_DIR", str(root / "runtime"),
                   "--setenv", "HYPRSHELL_ISOLATED_TEST", "1", "--setenv", "PYTHONDONTWRITEBYTECODE", "1",
                   "dbus-run-session", "--", sys.executable, str(Path(__file__).resolve()),
                   *sys.argv[1:], "--inside", "--root", temporary]
        result = subprocess.run(command, check=False)
        output = Path(args.output)
        output.mkdir(parents=True, exist_ok=True)
        for path in list(root.glob("*.log")) + list(root.glob("*.json")):
            shutil.copyfile(path, output / path.name)
        raise SystemExit(result.returncode)


if __name__ == "__main__":
    main()
