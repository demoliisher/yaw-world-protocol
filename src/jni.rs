//! JNI bridge for Android — exposes the core functions as JNI natives.
//!
//! Kotlin side calls `NativeCore.encryptEnvelope(body, channel)` etc.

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


    /// Decrypt a {r,s,v} response with the request wrapper's keyData.
    /// `requestJson` is {"response":<rsv envelope>,"wrapper":<encrypt wrapper>}.
    /// Returns {"ok":..,"plaintext":..} or a structured failure.
    /// Java signature: String decryptEnvelopeWithKey(String requestJson)
    /// Generate a run track for a fence and its mandatory checkpoints.
    /// Track generation moved to the yaw-world-running-simulator crate (2026-12-04, the
    /// degenerate mode covers the fence-only plans this entry used to
    /// serve). The JNI symbol is gone on purpose: Kotlin's
    /// `RecordGenViewModel` treats a missing symbol or an `{"error":..}`
    /// answer the same way and falls back to its own `TrackFabricator`, so
    /// dropping the entry retires the Rust generator without touching the
    /// app. A future bridge hands the sim's RunRecord to `rowsFor` instead.


    /// Build the upload packet of `runnings/save/record` for one run.
    /// `requestJson` is `{"rrid":..,"salt5":..,"input":<ReportInput>}` — the same document the
    /// C ABI's `campus_build_run_packet` takes, and the same implementation (ffi.rs is the only
    /// copy). Returns the packet JSON (`body`, `envelope`, `runData`, the signature trio, the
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
    /// Same input and the same implementation as the C ABI's `campus_api_call`; the answer is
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
    /// Same input and the same implementation as the C ABI's `campus_login`: `{"session":<the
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
    /// Same input and the same implementation as the C ABI's `campus_obs_put`:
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
    /// Same input and output as the C ABI's `campus_obs_run_read`: the OBS form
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
        jstr(&mut env, &crate::api::obs_read::run_read_json(&input))
    }

    /// The `obs/temporary/url` request body for a **Get** ticket over one run object.
    /// Same input and output as the C ABI's `campus_obs_read_ticket_body`:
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
    /// Same input and the same implementation as the C ABI's `campus_path_sign`:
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
        jstr(&mut env, &crate::collect::begin_json(&input))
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
        jstr(&mut env, &crate::collect::restore_json(&input))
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
        jstr(&mut env, &crate::collect::fix_json(&input))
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
        jstr(&mut env, &crate::collect::tick_json(&input))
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
        jstr(&mut env, &crate::collect::screen_state_json(&input))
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
        jstr(&mut env, &crate::collect::pause_json(&input))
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
        jstr(&mut env, &crate::collect::resume_json(&input))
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
        jstr(&mut env, &crate::collect::finish_json(&input))
    }

    /// The normalized school-name digest used as a cache key.
    /// `requestJson` is `{"name":".."}`; answers `{"normalized","digest"}`. Same
    /// implementation as the C ABI's `campus_data_school_key`.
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

    /// The history page's per-record credited stats: the loaded record list in, every record's
    /// credited mileage and validity out — see `ffi::history_table_json`.
    /// Java signature: String historyTable(String requestJson)
    #[no_mangle]
    pub extern "C" fn Java_gh_shizkmoon_yawworld_data_api_NativeCore_historyTable(
        mut env: JNIEnv,
        _class: JClass,
        request: JString,
    ) -> jstring {
        let input = input_str(&mut env, &request);
        jstr(&mut env, &crate::ffi::history_table_json(&input))
    }

    /// The "already credited today" number the sim page's preview subtracts from the daily cap —
    /// see `ffi::credited_today_json`.
    /// Java signature: String creditedToday(String requestJson)
    #[no_mangle]
    pub extern "C" fn Java_gh_shizkmoon_yawworld_data_api_NativeCore_creditedToday(
        mut env: JNIEnv,
        _class: JClass,
        request: JString,
    ) -> jstring {
        let input = input_str(&mut env, &request);
        jstr(&mut env, &crate::ffi::credited_today_json(&input))
    }

    /// The mod's two admission verdicts for one start moment — see `ffi::mod_covers_json`.
    /// Java signature: String modCovers(String requestJson)
    #[no_mangle]
    pub extern "C" fn Java_gh_shizkmoon_yawworld_data_api_NativeCore_modCovers(
        mut env: JNIEnv,
        _class: JClass,
        request: JString,
    ) -> jstring {
        let input = input_str(&mut env, &request);
        jstr(&mut env, &crate::ffi::mod_covers_json(&input))
    }

    /// The run-completion verdicts — see `ffi::run_verdict_json`.
    /// Java signature: String runVerdict(String requestJson)
    #[no_mangle]
    pub extern "C" fn Java_gh_shizkmoon_yawworld_data_api_NativeCore_runVerdict(
        mut env: JNIEnv,
        _class: JClass,
        request: JString,
    ) -> jstring {
        let input = input_str(&mut env, &request);
        jstr(&mut env, &crate::ffi::run_verdict_json(&input))
    }

    /// The stored run → the packet, with the minted snapshot carried alongside — see
    /// `ffi::saved_run_packet_json`.
    /// Java signature: String savedRunPacket(String requestJson)
    #[no_mangle]
    pub extern "C" fn Java_gh_shizkmoon_yawworld_data_api_NativeCore_savedRunPacket(
        mut env: JNIEnv,
        _class: JClass,
        request: JString,
    ) -> jstring {
        let input = input_str(&mut env, &request);
        jstr(&mut env, &crate::ffi::saved_run_packet_json(&input))
    }

    /// The five-checkpoint request with its point table — see `ffi::five_point_json`.
    /// Java signature: String fivePoint(String requestJson)
    #[no_mangle]
    pub extern "C" fn Java_gh_shizkmoon_yawworld_data_api_NativeCore_fivePoint(
        mut env: JNIEnv,
        _class: JClass,
        request: JString,
    ) -> jstring {
        let input = input_str(&mut env, &request);
        jstr(&mut env, &crate::ffi::five_point_json(&input))
    }

    /// The `runModePolicy` read with its rule table — see `ffi::run_policy_json`.
    /// Java signature: String runPolicy(String requestJson)
    #[no_mangle]
    pub extern "C" fn Java_gh_shizkmoon_yawworld_data_api_NativeCore_runPolicy(
        mut env: JNIEnv,
        _class: JClass,
        request: JString,
    ) -> jstring {
        let input = input_str(&mut env, &request);
        jstr(&mut env, &crate::ffi::run_policy_json(&input))
    }

    /// The write path's presigned-PUT ticket body — see `ffi::obs_put_ticket_body_json`.
    /// Java signature: String obsPutTicketBody(String requestJson)
    #[no_mangle]
    pub extern "C" fn Java_gh_shizkmoon_yawworld_data_api_NativeCore_obsPutTicketBody(
        mut env: JNIEnv,
        _class: JClass,
        request: JString,
    ) -> jstring {
        let input = input_str(&mut env, &request);
        jstr(&mut env, &crate::ffi::obs_put_ticket_body_json(&input))
    }

    /// The `obs/temporary/url` data → the ticket — see `ffi::obs_ticket_parse_json`.
    /// Java signature: String obsTicketParse(String requestJson)
    #[no_mangle]
    pub extern "C" fn Java_gh_shizkmoon_yawworld_data_api_NativeCore_obsTicketParse(
        mut env: JNIEnv,
        _class: JClass,
        request: JString,
    ) -> jstring {
        let input = input_str(&mut env, &request);
        jstr(&mut env, &crate::ffi::obs_ticket_parse_json(&input))
    }

    /// The record detail's form table — see `ffi::record_detail_form_json`.
    /// Java signature: String recordDetailForm(String requestJson)
    #[no_mangle]
    pub extern "C" fn Java_gh_shizkmoon_yawworld_data_api_NativeCore_recordDetailForm(
        mut env: JNIEnv,
        _class: JClass,
        request: JString,
    ) -> jstring {
        let input = input_str(&mut env, &request);
        jstr(&mut env, &crate::ffi::record_detail_form_json(&input))
    }

    /// The history list's form table with the credited verdicts — see `ffi::history_form_json`.
    /// Java signature: String historyForm(String requestJson)
    #[no_mangle]
    pub extern "C" fn Java_gh_shizkmoon_yawworld_data_api_NativeCore_historyForm(
        mut env: JNIEnv,
        _class: JClass,
        request: JString,
    ) -> jstring {
        let input = input_str(&mut env, &request);
        jstr(&mut env, &crate::ffi::history_form_json(&input))
    }

    /// The semester card's form table — see `ffi::semester_card_json`.
    /// Java signature: String semesterCard(String requestJson)
    #[no_mangle]
    pub extern "C" fn Java_gh_shizkmoon_yawworld_data_api_NativeCore_semesterCard(
        mut env: JNIEnv,
        _class: JClass,
        request: JString,
    ) -> jstring {
        let input = input_str(&mut env, &request);
        jstr(&mut env, &crate::ffi::semester_card_json(&input))
    }

    /// The fence rings → the `geoFencesJson` blob — see `ffi::geo_fences_json`.
    /// Java signature: String geoFencesJson(String requestJson)
    #[no_mangle]
    pub extern "C" fn Java_gh_shizkmoon_yawworld_data_api_NativeCore_geoFencesJson(
        mut env: JNIEnv,
        _class: JClass,
        request: JString,
    ) -> jstring {
        let input = input_str(&mut env, &request);
        jstr(&mut env, &crate::ffi::geo_fences_json(&input))
    }
}
