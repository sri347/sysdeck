# sysdeck

One screen that shows what is wrong with a Windows development PC and fixes what it safely can. Native Rust, one 5 MB file,
no account, no telemetry, nothing to pay for.

- **Problems**, worst first. Click a title for the details. **Confirm** is always a second click, after the consequence is shown.
- **What to buy** appears only on hardware problems and only answers when clicked. It opens an Amazon *search* for the matching
  part. sysdeck does not check prices, sellers or stock, and earns nothing from it.
- **Why it slowed down** records the cause while sysdeck is open. A mark on the graph shows when.
- **Dev** lists tool versions, cache sizes and which of your programs hold a network port.
- F5 scans again.
- `sysdeck.exe --minimized` starts it in the taskbar, for use at login. Opening it again shows the same window.

## What it can change

Turn on Windows long paths (asks for admin rights), turn on Git long paths, delete temp files older than 24 hours,
delete crash dumps, update apps through winget, end one of your processes. Everything else only opens the right Windows page.

## What it cannot see

- Processor use of protected processes such as Defender. It says "a protected process" rather than guess.
- Temperatures and SSD wear, which need admin rights or a driver.
- Backup apps other than File History and OneDrive.
- Battery figures are the battery's own; a faulty gauge gives a wrong reading.

A check that fails is reported as "could not check", never as healthy.

It uses the network only when you click a web link or an update, plus winget reading its app list during a scan.
Settings are kept in `%APPDATA%\sysdeck`. To build it, see [toolchain/README.md](toolchain/README.md).
