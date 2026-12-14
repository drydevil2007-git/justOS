// What justOS prints on screen while it boots under QEMU, line for line in the
// kernel's own format:
//   banner  -> system/kernel/src/shell.rs        `banner()`
//   [ t ]   -> system/kernel/src/console/mod.rs  `log()`: "[{:>5}.{:03}] info  source: message"
// and messages from main.rs, arch/smp.rs, driver/mod.rs, dev/net.rs,
// dev/audio.rs, net/mod.rs, net/sntp.rs, linux/wayland/mod.rs, sysupdate.rs.
// Driver versions come from system/drivers/*/Cargo.toml, device names from
// dev/pci.rs `class_name`.

export type LogLine =
  | {kind: 'blank'}
  | {kind: 'title'}
  | {kind: 'sub'; text: string}
  | {kind: 'log'; ms: number; level: 'info ' | 'warn ' | 'error'; source: string; text: string};

export const BOOT_LOG: LogLine[] = [
  {kind: 'blank'},
  {kind: 'title'},
  {kind: 'sub', text: 'QEMU Virtual CPU version 2.5+ · 1920x1080 framebuffer · loader: UEFI'},
  {kind: 'blank'},
  {kind: 'log', ms: 12, level: 'info ', source: 'kernel', text: '2.0 GiB of memory, 1.9 GiB free'},
  {kind: 'log', ms: 12, level: 'info ', source: 'kernel', text: 'Secure Boot: on'},
  {kind: 'log', ms: 31, level: 'info ', source: 'smp', text: '4 processors running'},
  {kind: 'log', ms: 188, level: 'info ', source: 'drivers', text: 'ahci 1.1.0 installed for SATA controller (AHCI) (pci 00:1f.2)'},
  {kind: 'log', ms: 204, level: 'info ', source: 'drivers', text: 'e1000 1.1.0 installed for Ethernet controller (pci 00:02.0)'},
  {kind: 'log', ms: 219, level: 'info ', source: 'drivers', text: 'hda 1.2.0 installed for HD audio controller (pci 00:1b.0)'},
  {kind: 'log', ms: 236, level: 'info ', source: 'drivers', text: 'xhci 1.1.0 installed for USB 3 controller (xHCI) (pci 00:04.0)'},
  {kind: 'log', ms: 251, level: 'info ', source: 'drivers', text: 'virtiogpu 1.3.0 installed for VGA display (pci 00:01.0)'},
  {kind: 'log', ms: 262, level: 'info ', source: 'net', text: 'net0: MAC 52:54:00:12:34:56'},
  {kind: 'log', ms: 274, level: 'info ', source: 'audio', text: 'audio0: HD Audio, 48000 Hz, 2 channels'},
  {kind: 'log', ms: 731, level: 'info ', source: 'net', text: 'net0: address 10.0.2.15, gateway 10.0.2.2, DNS 10.0.2.3'},
  {kind: 'log', ms: 902, level: 'info ', source: 'time', text: 'time from the network: 1797627600'},
  {kind: 'log', ms: 1140, level: 'info ', source: 'wayland', text: 'compositor started (process 7)'},
  {kind: 'log', ms: 1388, level: 'info ', source: 'update', text: 'justOS 0.18.0 works: slot A confirmed'},
];

export const stamp = (ms: number) =>
  `[${String(Math.floor(ms / 1000)).padStart(5, ' ')}.${String(ms % 1000).padStart(3, '0')}]`;
