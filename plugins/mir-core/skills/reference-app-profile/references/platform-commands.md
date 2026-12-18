# Platform metadata commands

- macOS application (`.app`, or `.dmg`/`.pkg` expanded to one): list `Contents/` (Frameworks, PlugIns,
  XPC services, helpers, `Resources/app.asar` for Electron); `plutil -p Contents/Info.plist` (bundle id,
  minimum OS, URL schemes, `NS*UsageDescription`, App Transport Security, update feed keys);
  `codesign -dv --verbose=4` and `codesign -d --entitlements -` (team, hardened runtime, sandbox and
  entitlements); `spctl -a -vv` (Gatekeeper and notarization); `otool -L` on the main executable.
- Electron or other JavaScript bundle: the bundled `package.json` (name, version, dependencies, update
  library); configuration files shipped beside it. Do not read or trace application source.
- Android APK: `unzip -l` (native library ABIs and names that identify a framework);
  `aapt dump badging` or `apkanalyzer manifest print` (SDK levels, permissions, exported components,
  intent filters, network security config); `apksigner verify --print-certs` (signing scheme, certificate).
- Web service: `curl -sI` on the pages the owner named (CSP, HSTS, frame and referrer policy, cookie flags,
  server and CDN hints); `robots.txt`, `/.well-known/security.txt` and other well-known files; framework
  markers in the returned HTML. Use a browser HAR only when the owner supplies one or asks for it.
- Other formats: list the container and its signing only; everything else is `Unknown`.

