# Binding cleanup safety

Hyprshell identifies its dynamically registered bindings by the reserved
`hyprshell-keybind: ` description prefix. Do not use that prefix for desktop
bindings. Older, unmarked bindings are not claimed by this cleanup.

Hyprland's chord-based unbind can remove more than one binding, including
bindings in other submaps. Before removing anything, Hyprshell checks every
planned chord against the complete binding table. A shared chord containing an
unmarked binding aborts cleanup, so registration does not proceed either.
Duplicate marked bindings are removed with one request per chord.

Removal uses Hyprshell's modifier ordering (the navigation modifier before
Shift). Modifier-only keys are also removed without their implicit modifier:
Hyprland reports `Control_L` with a Ctrl mask even when its registered display
chord has no explicit `CTRL +` prefix. Both supported spellings are preflighted
as one chord; this is not a fallback to another registration backend.

Unknown modifier bits, unsupported key representations, and potentially
overlapping keycode/catch-all bindings are refused rather than guessed. Resolve
the reported conflict yourself. If an older Hyprshell left unmarked bindings,
a user-controlled fresh compositor session is the safest migration; Hyprshell
does not reload or restart Hyprland automatically.

Cleanup rechecks the complete snapshot before each removal and verifies the
result afterward. IPC failures or concurrent changes stop further removals;
already completed removals are not rolled back. Avoid concurrent compositor
configuration changes during startup. Snapshot checking is not an atomic
compositor transaction: a change between the check and unbind is still possible.

Dispatcher and argument fields, including Lua callback references, are compared
as opaque data. They are never executed or reconstructed. This is a conservative
guard around the existing description-based cleanup, not the persistent
ownership registry proposed in #529.

Unit coverage: `cargo test -p hyprshell-exec-lib --lib binds::cleanup`.

For isolated compositor coverage, build
`cargo build -p hyprshell-exec-lib --example binding_cleanup`, then run:

```sh
python test-files/binding-cleanup.py \
  --probe "$PWD/target/debug/examples/binding_cleanup" \
  --weston-root /path/to/extracted/weston \
  --aquamarine-library /path/to/compatible/aquamarine/build \
  --output /path/to/test-results
```

The harness requires bubblewrap, dbus-run-session, Hyprland 0.57, and a headless
Weston installation. It uses a private runtime directory, PID/network/IPC
namespaces, read-only host filesystem, and only a render node, not input
devices. It never attaches to the host compositor. The nested Wayland backend
may require an uninstalled Aquamarine protocol-negotiation compatibility build.
