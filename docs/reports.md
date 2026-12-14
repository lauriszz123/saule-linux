# System reports over the internet

A system report (Settings → General → About → Create Report, or the
report shortcut) is saved to every USB drive plugged in. A machine set
up to send reports also sends it to the private repository
`lauriszz123/saule-reports`, so it can be read without the drive.

## How it is sent

`system/src/send.rs`, in saule-system, as root:

- **Where it goes.** Each report becomes a branch of its own,
  `reports/MACHINE/MOMENT`, with the report as its only file. It is
  pushed with git over SSH, so nothing is fetched first and two machines
  never collide.
- **The key.** The repository's deploy key may write to that repository
  alone. It is never in an update, because updates are public: an update
  takes a fixed list of files (`install/src/update.rs`, `bundle`), and a
  test checks the key is not among them. It comes on the USB stick:
  `make usb-image` puts `keys/report-deploy` at the stick's top as
  `saule-report.key` (`D:\saule-report.key` on Windows).
  - Installing from the stick copies it to `/data/system/report.key`
    (root's alone, mode 600), so the machine sends reports from its
    first start.
  - A machine already installed takes it from the stick the next time a
    report is made with the stick plugged in.
- **GitHub's identity.** GitHub is checked against its published host
  key, built in. Nothing is sent to a server without it.
- **What it needs.** It needs the command-line tools (git, ssh) that
  every machine installs from `config/packages.list`. Without them, or
  without the key, reports go to drives only, as before.
- **What the screen says.** The status file `report` says `sent N`,
  `sent off` or `sent failed WHY`. The window manager says "System
  Report Sent", or "System Report Not Sent" with the reason.

## Cleaning itself

Each time a machine sends a report, it deletes its own report branches
older than 14 days, keeping its newest 5 whatever their age
(`KEEP_DAYS`, `KEEP_NEWEST` in `send.rs`). A branch whose name is not a
report's moment is never deleted. Reports fetched to this machine stay
in `build/reports/`.

## Where the key is kept

The private half is `keys/report-deploy` on the build machine. `keys/` is
never committed. The public half is the repository's only deploy key,
"Saule Linux machines". To replace a lost or leaked key:

```
gh repo deploy-key list -R lauriszz123/saule-reports
gh repo deploy-key delete ID -R lauriszz123/saule-reports
ssh-keygen -t ed25519 -N '' -C 'saule-linux report sender' -f keys/report-deploy
gh repo deploy-key add keys/report-deploy.pub -R lauriszz123/saule-reports --allow-write --title 'Saule Linux machines'
```

Then build the stick again (`make usb-image`) and flash it, or copy the
new private key to the stick as `saule-report.key`, and on each machine
make a report with the stick plugged in. Remove
`/data/system/report.key` on a machine first if it still has the old
key: a key on the stick that differs from the kept one replaces it.

## Reading them

```
scripts/fetch-reports.sh
```

This fetches each report not already in `build/reports/`, named
`MACHINE-saule-report-MOMENT.txt`.
