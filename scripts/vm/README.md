# Ubuntu ARM test guest

`run-ubuntu-arm.sh` starts an Ubuntu aarch64 test guest under QEMU with Apple's
HVF accelerator on Apple Silicon macOS.

The default launch is headless and forwards SSH to `127.0.0.1:2222`:

```sh
scripts/vm/run-ubuntu-arm.sh
ssh -p 2222 127.0.0.1
```

Use the Cocoa virtio framebuffer for live-window checks:

```sh
scripts/vm/run-ubuntu-arm.sh gui
```

Keep the qcow2 disk (`ubuntu-arm.qcow2`) and mutable EFI variables
(`efi_vars.fd`) outside the repository checkout (default `~/VMs`, overridable
via `KETTLE_VM_DIR`). The launcher restricts their permissions (`0700`/`0600`)
and uses SSH as the automation boundary so commands run as the guest user
rather than root.

Shut down cleanly before inspecting the disk:

```sh
ssh -p 2222 127.0.0.1 'sudo systemctl poweroff'
qemu-img check ~/VMs/ubuntu-arm.qcow2
```

Run `sudo fstrim -av` in the guest before shutdown when substantial build data
has been removed. The launcher enables `discard=unmap` so freed blocks return
to the sparse qcow2 image.
