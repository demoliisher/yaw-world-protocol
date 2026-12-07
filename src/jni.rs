//! JNI bridge for Android — the `.so`'s only real export surface.
//!
//! One `pub extern "C"` per `NativeCore` member, each forwarding a JSON string to the matching
//! `crate::ffi` function; the naming rule and the Kotlin↔Rust table are documented in `ffi/mod.rs`.
//! Java signatures are `String name(String requestJson)` unless a comment says otherwise.

#[cfg(feature = "jni-bridge")]
mod bridge {
    use jni::objects::{JClass, JString};
    use jni::sys::jstring;
    use jni::JNIEnv;

    fn jstr(env: &mut JNIEnv, s: &str) -> jstring {
        env.new_string(s).unwrap().into_raw()
    }

    fn input_str(env: &mut JNIEnv, s: &JString) -> String {
        env.get_string(s).unwrap().into()
    }


    // Not here on purpose: `simRun` (run track generation) moved to the yaw-world-running-simulator
    // crate (2026-12-04, its degenerate mode covers the fence-only plans this entry used to serve).
    // The JNI symbol is gone: Kotlin's `RecordGenViewModel` treats a missing symbol or an
    // `{"error":..}` answer the same way and falls back to its own `TrackFabricator`, so dropping
    // the entry retired the Rust generator without touching the app. A future bridge hands the
    // sim's RunRecord to `rowsFor` instead.

    /// Build the upload packet of `runnings/save/record` for one run.
    /// `requestJson` is `{"rrid":..,"salt5":..,"input":<ReportInput>}` — the same document the
    /// `ffi::build_run_packet_json` takes — the one implementation of the packet (`ffi/protocol.rs`
    /// is the only copy). Returns the packet JSON (`body`, `envelope`, `runData`, the signature trio, the
    /// derived scalars), or `{"error":..}` when the input is not a report.
    ///
    /// A string the JVM cannot hand over as UTF-8 (a label with a character outside the BMP is
    /// encoded in modified UTF-8 as two surrogate halves) becomes an empty request, i.e. the
    /// `invalid input` answer — the Kotlin caller then builds the packet itself instead of the
    /// process aborting on a panic inside the JNI frame.
    /// Java signature: String buildRunPacket(String requestJson)
    #[no_mangle]
    pub extern "C" fn Java_gh_shizkmoon_yawworld_data_api_NativeCore_buildRunPacket(
        mut env: JNIEnv,
        _class: JClass,
        request: JString,
    ) -> jstring {
        let input = env
            .get_string(&request)
            .map(String::from)
            .unwrap_or_default();
        jstr(&mut env, &crate::ffi::build_run_packet_json(&input))
    }

    /// Send one gateway call and return the opened answer.
    /// The request and the answer are both formed in `ffi::api_call_json`; the answer is
    /// `{"endpoint","ok","status","error","message","dataJson","raw","decrypted"}`, with
    /// `status` 0 for a transport failure and `{"error":..}` for input the core cannot use.
    /// Java signature: String apiCall(String requestJson)
    #[no_mangle]
    pub extern "C" fn Java_gh_shizkmoon_yawworld_data_api_NativeCore_apiCall(
        mut env: JNIEnv,
        _class: JClass,
        request: JString,
    ) -> jstring {
        let input = input_str(&mut env, &request);
        jstr(&mut env, &crate::ffi::api_call_json(&input))
    }

    /// Send one password login and hand back the session the answer describes.
    /// `ffi::login_json` — `{"session":<the
    /// anonymous session>,"account":..,"password":..,"loginType":1,"uuid":..}`, and the
    /// answer is `{"request","result","session","sessionError"}`. The body, the `Authorization`
    /// header and both envelopes are built in core, so the app never composes a login request.
    /// Java signature: String login(String requestJson)
    #[no_mangle]
    pub extern "C" fn Java_gh_shizkmoon_yawworld_data_api_NativeCore_login(
        mut env: JNIEnv,
        _class: JClass,
        request: JString,
    ) -> jstring {
        let input = input_str(&mut env, &request);
        jstr(&mut env, &crate::ffi::login_json(&input))
    }

    /// PUT one presigned OBS object.
    /// `ffi::obs_put_json` —
    /// `{"url","headers","body"}` in, `{"status","body","location","failure"}` out.
    /// Java signature: String obsPut(String requestJson)
    #[no_mangle]
    pub extern "C" fn Java_gh_shizkmoon_yawworld_data_api_NativeCore_obsPut(
        mut env: JNIEnv,
        _class: JClass,
        request: JString,
    ) -> jstring {
        let input = input_str(&mut env, &request);
        jstr(&mut env, &crate::ffi::obs_put_json(&input))
    }

    /// Read one run's OBS track object and decode it into renderer-ready series.
    /// `ffi::obs_run_read_json`: the OBS form
    /// GETs the presigned URL, the legacy `jsonFromObs = 0` detail form needs no
    /// network. A missing or refused ticket comes back as `{"error":…}`.
    /// Java signature: String obsRunRead(String requestJson)
    #[no_mangle]
    pub extern "C" fn Java_gh_shizkmoon_yawworld_data_api_NativeCore_obsRunRead(
        mut env: JNIEnv,
        _class: JClass,
        request: JString,
    ) -> jstring {
        let input = input_str(&mut env, &request);
        jstr(&mut env, &crate::ffi::obs_run_read_json(&input))
    }

    /// The `obs/temporary/url` request body for a **Get** ticket over one run object.
    /// `ffi::obs_read_ticket_body_json` —
    /// `{"startTime":<ms>,"uuid":"…","sportType":1}` (or `{"objectKey":…}`) in,
    /// the body string out.
    /// Java signature: String obsReadTicketBody(String requestJson)
    #[no_mangle]
    pub extern "C" fn Java_gh_shizkmoon_yawworld_data_api_NativeCore_obsReadTicketBody(
        mut env: JNIEnv,
        _class: JClass,
        request: JString,
    ) -> jstring {
        let input = input_str(&mut env, &request);
        jstr(&mut env, &crate::ffi::obs_read_ticket_body_json(&input))
    }


    /// The run domain's per-request body signature.
    /// `ffi::path_sign_json` —
    /// `{"path","origin"?,"salt"?}` in, `{"sign"}` out.
    /// Java signature: String pathSign(String requestJson)
    #[no_mangle]
    pub extern "C" fn Java_gh_shizkmoon_yawworld_data_api_NativeCore_pathSign(
        mut env: JNIEnv,
        _class: JClass,
        request: JString,
    ) -> jstring {
        let input = input_str(&mut env, &request);
        jstr(&mut env, &crate::ffi::path_sign_json(&input))
    }

    /// Start a run in the collector engine.
    /// `requestJson` is `{"nowElapsedMillis","nowWallMillis","timeIntervalSeconds"?,"fence"?}`,
    /// where `fence` is the run area ring in GCJ-02 (`[[lat,lng],...]`, first vertex not repeated).
    /// Returns the run snapshot, or `{"error":..}` when the document does not parse.
    /// Java signature: String collectorBegin(String requestJson)
    #[no_mangle]
    pub extern "C" fn Java_gh_shizkmoon_yawworld_data_api_NativeCore_collectorBegin(
        mut env: JNIEnv,
        _class: JClass,
        request: JString,
    ) -> jstring {
        let input = input_str(&mut env, &request);
        jstr(&mut env, &crate::ffi::begin_json(&input))
    }

    /// Rebuild the live run from a persisted session (process death). Same document as the stored
    /// `RunSessionState` plus `samples`, `stepRows`, `speedRows` and `nowElapsedMillis` /
    /// `nowWallMillis`; returns the restored snapshot.
    /// Java signature: String collectorRestore(String requestJson)
    #[no_mangle]
    pub extern "C" fn Java_gh_shizkmoon_yawworld_data_api_NativeCore_collectorRestore(
        mut env: JNIEnv,
        _class: JClass,
        request: JString,
    ) -> jstring {
        let input = input_str(&mut env, &request);
        jstr(&mut env, &crate::ffi::restore_json(&input))
    }

    /// Judge one fix. The document is `{"nowElapsedMillis","lat","lng","timestampMillis",
    /// "accuracyMeters"?,"altitudeMeters"?,"satellites","provider","speedMetersPerSecond",
    /// "isMock"}` with the coordinates already in GCJ-02; the answer carries the row this fix
    /// produced (`row`, absent for a mock fix) and whether the hop counted.
    /// Java signature: String collectorFix(String requestJson)
    #[no_mangle]
    pub extern "C" fn Java_gh_shizkmoon_yawworld_data_api_NativeCore_collectorFix(
        mut env: JNIEnv,
        _class: JClass,
        request: JString,
    ) -> jstring {
        let input = input_str(&mut env, &request);
        jstr(&mut env, &crate::ffi::fix_json(&input))
    }

    /// One tick of the run clock: `{"nowElapsedMillis","nowWallMillis","stepsSoFar",
    /// "timeIntervalSeconds"?}`. The answer says whether a 10-second window closed and, if it did,
    /// the two rows that share it.
    /// Java signature: String collectorTick(String requestJson)
    #[no_mangle]
    pub extern "C" fn Java_gh_shizkmoon_yawworld_data_api_NativeCore_collectorTick(
        mut env: JNIEnv,
        _class: JClass,
        request: JString,
    ) -> jstring {
        let input = input_str(&mut env, &request);
        jstr(&mut env, &crate::ffi::tick_json(&input))
    }

    /// A screen on/off broadcast: `{"screenOff":bool,"nowWallMillis":..}`. The row column it
    /// drives only ever steps forward (`1` → `2` → `3`).
    /// Java signature: String collectorScreenState(String requestJson)
    #[no_mangle]
    pub extern "C" fn Java_gh_shizkmoon_yawworld_data_api_NativeCore_collectorScreenState(
        mut env: JNIEnv,
        _class: JClass,
        request: JString,
    ) -> jstring {
        let input = input_str(&mut env, &request);
        jstr(&mut env, &crate::ffi::screen_state_json(&input))
    }

    /// Freeze the run clock: `{"nowElapsedMillis":..}` in, the snapshot out.
    /// Java signature: String collectorPause(String requestJson)
    #[no_mangle]
    pub extern "C" fn Java_gh_shizkmoon_yawworld_data_api_NativeCore_collectorPause(
        mut env: JNIEnv,
        _class: JClass,
        request: JString,
    ) -> jstring {
        let input = input_str(&mut env, &request);
        jstr(&mut env, &crate::ffi::pause_json(&input))
    }

    /// Continue a paused run; the paused span is not counted.
    /// Java signature: String collectorResume(String requestJson)
    #[no_mangle]
    pub extern "C" fn Java_gh_shizkmoon_yawworld_data_api_NativeCore_collectorResume(
        mut env: JNIEnv,
        _class: JClass,
        request: JString,
    ) -> jstring {
        let input = input_str(&mut env, &request);
        jstr(&mut env, &crate::ffi::resume_json(&input))
    }

    /// End the run; the answer is the final snapshot (`distanceMeters` and the run clock are what
    /// the saved record quotes).
    /// Java signature: String collectorFinish(String requestJson)
    #[no_mangle]
    pub extern "C" fn Java_gh_shizkmoon_yawworld_data_api_NativeCore_collectorFinish(
        mut env: JNIEnv,
        _class: JClass,
        request: JString,
    ) -> jstring {
        let input = input_str(&mut env, &request);
        jstr(&mut env, &crate::ffi::finish_json(&input))
    }

    /// The normalized school-name digest used as a cache key.
    /// `requestJson` is `{"name":".."}`; answers `{"normalized","digest"}`. Same
    /// implementation as `ffi::school_key_json`.
    /// Java signature: String schoolKey(String requestJson)
    #[no_mangle]
    pub extern "C" fn Java_gh_shizkmoon_yawworld_data_api_NativeCore_schoolKey(
        mut env: JNIEnv,
        _class: JClass,
        request: JString,
    ) -> jstring {
        let input = input_str(&mut env, &request);
        jstr(&mut env, &crate::ffi::school_key_json(&input))
    }

    /// One school's road network out of its GeoJSON.
    /// `requestJson` is `{"geojson","digest","label","url"}`; answers `{"ok":true,..}` or
    /// `{"ok":false}` when nothing drawable survives.
    /// Java signature: String schoolRoads(String requestJson)
    #[no_mangle]
    pub extern "C" fn Java_gh_shizkmoon_yawworld_data_api_NativeCore_schoolRoads(
        mut env: JNIEnv,
        _class: JClass,
        request: JString,
    ) -> jstring {
        let input = input_str(&mut env, &request);
        jstr(&mut env, &crate::ffi::school_roads_json(&input))
    }

    /// A reverse-geocoding response → the segments the packet's `address` is built from.
    /// `requestJson` is `{"source":"amap"|"nominatim","response":{..}}`; answers
    /// `{"province","city","district"}`.
    /// Java signature: String address(String requestJson)
    #[no_mangle]
    pub extern "C" fn Java_gh_shizkmoon_yawworld_data_api_NativeCore_address(
        mut env: JNIEnv,
        _class: JClass,
        request: JString,
    ) -> jstring {
        let input = input_str(&mut env, &request);
        jstr(&mut env, &crate::ffi::address_json(&input))
    }


    /// The packet's kilocalories from the whole-run average pace.
    /// `requestJson` is `{"profileWeightKg","male","distanceMeters","durationSeconds"}`;
    /// answers `{"kcal":N}`.
    /// Java signature: String calorie(String requestJson)
    #[no_mangle]
    pub extern "C" fn Java_gh_shizkmoon_yawworld_data_api_NativeCore_calorie(
        mut env: JNIEnv,
        _class: JClass,
        request: JString,
    ) -> jstring {
        let input = input_str(&mut env, &request);
        jstr(&mut env, &crate::ffi::calorie_json(&input))
    }


    /// The body weight the arithmetic uses, with the official 67 kg / 54 kg fallback.
    /// `requestJson` is `{"profileWeightKg","male"}`; answers `{"weightKg":N}`.
    /// Java signature: String weight(String requestJson)
    #[no_mangle]
    pub extern "C" fn Java_gh_shizkmoon_yawworld_data_api_NativeCore_weight(
        mut env: JNIEnv,
        _class: JClass,
        request: JString,
    ) -> jstring {
        let input = input_str(&mut env, &request);
        jstr(&mut env, &crate::ffi::weight_json(&input))
    }


    /// Read one cache entry from the directory the caller names.
    /// `requestJson` is `{"root","policy","maxBytes","maxEntries","key","ttlSecs"?,"nowSecs"?}`;
    /// answers `{"state","text","dataBase64"}`.
    /// Java signature: String cacheRead(String requestJson)
    #[no_mangle]
    pub extern "C" fn Java_gh_shizkmoon_yawworld_data_api_NativeCore_cacheRead(
        mut env: JNIEnv,
        _class: JClass,
        request: JString,
    ) -> jstring {
        let input = input_str(&mut env, &request);
        jstr(&mut env, &crate::ffi::cache_read_json(&input))
    }

    /// Write one cache entry, then evict the oldest beyond `maxEntries`.
    /// `requestJson` is the same document plus `"text"` or `"dataBase64"`; answers `{"ok":true}`.
    /// Java signature: String cacheWrite(String requestJson)
    #[no_mangle]
    pub extern "C" fn Java_gh_shizkmoon_yawworld_data_api_NativeCore_cacheWrite(
        mut env: JNIEnv,
        _class: JClass,
        request: JString,
    ) -> jstring {
        let input = input_str(&mut env, &request);
        jstr(&mut env, &crate::ffi::cache_write_json(&input))
    }


    /// The keys currently on disk, sorted.
    /// Java signature: String cacheKeys(String requestJson)
    #[no_mangle]
    pub extern "C" fn Java_gh_shizkmoon_yawworld_data_api_NativeCore_cacheKeys(
        mut env: JNIEnv,
        _class: JClass,
        request: JString,
    ) -> jstring {
        let input = input_str(&mut env, &request);
        jstr(&mut env, &crate::ffi::cache_keys_json(&input))
    }

    /// Remove one cache entry.
    /// Java signature: String cacheDelete(String requestJson)
    #[no_mangle]
    pub extern "C" fn Java_gh_shizkmoon_yawworld_data_api_NativeCore_cacheDelete(
        mut env: JNIEnv,
        _class: JClass,
        request: JString,
    ) -> jstring {
        let input = input_str(&mut env, &request);
        jstr(&mut env, &crate::ffi::cache_delete_json(&input))
    }

    /// Version string.
    /// Java signature: String version()
    #[no_mangle]
    pub extern "C" fn Java_gh_shizkmoon_yawworld_data_api_NativeCore_version(
        mut env: JNIEnv,
        _class: JClass,
    ) -> jstring {
        jstr(&mut env, crate::ffi::CORE_VERSION)
    }
    /// One Amap reverse-geocode request.
    /// Java signature: String sourceAmap(String requestJson)
    #[no_mangle]
    pub extern "C" fn Java_gh_shizkmoon_yawworld_data_api_NativeCore_sourceAmap(
        mut env: JNIEnv,
        _class: JClass,
        request: JString,
    ) -> jstring {
        let input = input_str(&mut env, &request);
        jstr(&mut env, &crate::ffi::source_amap_json(&input))
    }

    /// One Nominatim reverse-geocode request.
    /// Java signature: String sourceNominatim(String requestJson)
    #[no_mangle]
    pub extern "C" fn Java_gh_shizkmoon_yawworld_data_api_NativeCore_sourceNominatim(
        mut env: JNIEnv,
        _class: JClass,
        request: JString,
    ) -> jstring {
        let input = input_str(&mut env, &request);
        jstr(&mut env, &crate::ffi::source_nominatim_json(&input))
    }

    /// One document (a school mod, a debug overlay), as text.
    /// Java signature: String sourceGeojson(String requestJson)
    #[no_mangle]
    pub extern "C" fn Java_gh_shizkmoon_yawworld_data_api_NativeCore_sourceGeojson(
        mut env: JNIEnv,
        _class: JClass,
        request: JString,
    ) -> jstring {
        let input = input_str(&mut env, &request);
        jstr(&mut env, &crate::ffi::source_geojson_json(&input))
    }


    /// The session document a gateway call signs with, built by `session.rs`.
    /// Java signature: String sessionDocument(String requestJson)
    #[no_mangle]
    pub extern "C" fn Java_gh_shizkmoon_yawworld_data_api_NativeCore_sessionDocument(
        mut env: JNIEnv,
        _class: JClass,
        request: JString,
    ) -> jstring {
        let input = input_str(&mut env, &request);
        jstr(&mut env, &crate::ffi::session_document_json(&input))
    }
    /// The live run's checkpoint progress: which points are passed, and which one is next.
    /// Java signature: String checkpoints(String requestJson)
    #[no_mangle]
    pub extern "C" fn Java_gh_shizkmoon_yawworld_data_api_NativeCore_checkpoints(
        mut env: JNIEnv,
        _class: JClass,
        request: JString,
    ) -> jstring {
        let input = input_str(&mut env, &request);
        jstr(&mut env, &crate::ffi::checkpoints_json(&input))
    }

    /// Manifest check: one school's ref list from the mods manifest (oldest first, newest last).
    /// The client decides from this whether a download is needed and which ref to switch to.
    /// Java signature: String schoolModManifest(String requestJson)
    #[no_mangle]
    pub extern "C" fn Java_gh_shizkmoon_yawworld_data_api_NativeCore_schoolModManifest(
        mut env: JNIEnv,
        _class: JClass,
        request: JString,
    ) -> jstring {
        let input = input_str(&mut env, &request);
        jstr(&mut env, &crate::ffi::school_mod_manifest_json(&input))
    }

    /// Download: the mod file at a chosen ref (or the newest), parsed attributes included.
    /// Java signature: String schoolModDownload(String requestJson)
    #[no_mangle]
    pub extern "C" fn Java_gh_shizkmoon_yawworld_data_api_NativeCore_schoolModDownload(
        mut env: JNIEnv,
        _class: JClass,
        request: JString,
    ) -> jstring {
        let input = input_str(&mut env, &request);
        jstr(&mut env, &crate::ffi::school_mod_download_json(&input))
    }

    /// Parse: a cached mod text, read into the session's attributes. No network.
    /// Java signature: String schoolModParse(String requestJson)
    #[no_mangle]
    pub extern "C" fn Java_gh_shizkmoon_yawworld_data_api_NativeCore_schoolModParse(
        mut env: JNIEnv,
        _class: JClass,
        request: JString,
    ) -> jstring {
        let input = input_str(&mut env, &request);
        jstr(&mut env, &crate::ffi::school_mod_parse_json(&input))
    }

    /// Set the HTTP proxy every core HTTP call goes through. `""` clears it.
    /// Returns "ok", or `{"error":..}` when the URL does not parse.
    /// Java signature: String setHttpProxy(String url)
    #[no_mangle]
    pub extern "C" fn Java_gh_shizkmoon_yawworld_data_api_NativeCore_setHttpProxy(
        mut env: JNIEnv,
        _class: JClass,
        url: JString,
    ) -> jstring {
        let url = input_str(&mut env, &url);
        match crate::http::set_proxy_url(&url) {
            Ok(()) => jstr(&mut env, "{\"ok\":true}"),
            Err(message) => jstr(&mut env, &crate::ffi::err(&message)),
        }
    }
}
