# yaw-world-protocol

The protocol core of [Yaw World](https://github.com/ShizkMoon/Yaw-World-Android), a third-party
Android client for the Sports World Campus running app. Everything that speaks the network —
the official protocol plus third-party HTTP — lives in this Rust crate; the Kotlin app is the
front end only, and consumes this crate as a prebuilt `libyaw_world_protocol.so`.

## What it does

- **Official protocol layer** (`src/api/`): the 23 public headers, `tokenSign` / `headerSign`
  signatures, the `{d,h,k,p,t}` request envelope (NetSecKit-style AES + RSA), response
  decryption, the run upload packet (45-key body + 31-field signature), and OBS track
  read-back.
- **Session layer** (`src/session/`): the record-submission state machine — generate, admit by
  time window, collect the server's checkpoints, pack, upload — plus the per-school mod
  document (manifest / download / parse over jsDelivr).
- **Collect engine** (`src/collect/`): the checkpoint and step judging the official client
  implements natively, re-ported.
- **Data semantics** (`src/data/`): school-name normalization, geocode response models.
- **Third-party sources** (`src/source/`): Amap and Nominatim reverse geocoding, jsDelivr
  document fetches — one request per call, orchestration stays in the app.
- **Simulator bridge** (`yaw-world-running-simulator`): the track generator rides the same
  `.so` through `simRun`; the mod and checkpoints are handed in by the caller.

The crate targets Android first (JNI, feature `jni-bridge`) but the session and collect layers
are plain library code tested with `cargo test`.

## Build

Rust 1.88+ (stable). Tests:

```sh
cargo test
```

The JNI surface compiles behind the `jni-bridge` feature; the Android client builds it with
`cargo ndk` (see the app repository's docs for the full flow).

## Data sources

The school road network comes from
[demoliisher/yaw-world-school-modules](https://github.com/demoliisher/yaw-world-school-modules)
(CC-BY-SA-4.0), published through jsDelivr as per-school mod documents.

## License

[PolyForm Noncommercial 1.0.0](LICENSE) — use, modification and redistribution for
noncommercial purposes; commercial distribution requires separate permission.
