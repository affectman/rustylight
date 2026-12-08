# Security policy

## Reporting a vulnerability

Report security problems privately through GitHub: open the repository's **Security** tab and choose **Report a vulnerability** ([direct link](https://github.com/affectman/rustylight/security/advisories/new)). Please do not open a public issue, discussion or pull request for them.

A useful report says:

- the Rustylight version (**Settings → About**), the platform and the device;
- the host it was connected to (Rustyshine or Sunshine, with its version);
- what an attacker needs: a position on the network, a malicious host, access to the device;
- the steps to reproduce, and what happens compared with what should happen.

Do not attach the client profile, its key or a keystore.

Rustylight is maintained by volunteers. You should get a first reply within a week. Once a fix is released, the advisory is published with credit to the reporter, unless you ask otherwise.

## Supported versions

Security fixes go into the latest release. Older versions are not patched: install the newest release over them.

## Scope

- **Pairing and trust.** The PIN exchange, the pinned host certificate and the client's own key, and how a changed host certificate is handled.
- **Parsing input from the network.** RTSP, control and media packets, FEC, encryption, mDNS answers, the app catalog and anything a hostile host or a device on the LAN can send.
- **Rustyshine extensions.** Clipboard, file transfer, the microphone and session handoff: data should flow only when the user turned the feature on and, for files, confirmed the transfer.
- **Key storage.** The protected profile on Windows and macOS, the Android keystore, and the app-private file on webOS.
- **Session reports.** A `rustylight-*.jsonl` report must not contain keys, certificates, the host address or input.

Out of scope: attacks that need root or administrator access to the client device, weaknesses of the GameStream protocol design that every compatible client shares (report those to the Moonlight project), and webOS developer mode itself, which LG controls.
