//! Procedural game patch modules (Phase 5 — WU-5C.2).
//!
//! Covers all 17 titles whose `dm/games/<id>/patches.py` files contain executable
//! `FRAME_STEP`, `STUBS`, `MATCH_FRAME_STEP`, or `MATCH_STUBS` code emitters / locators.
//! Their declarative `CUTS` / `OBS` / `MATCH_CUTS` tables live in `data/game_patches/*.toml`.

pub mod frame_steps_matched;
pub mod frame_steps_simple;
pub mod stubs_simple;
pub mod t01007300020fa000;
pub mod t01008c8012920000;
pub mod t0100a7c01b792000;

use std::collections::BTreeMap;

use polar_core::{LogSink, Result};

use crate::match_ir::{MatchError, MatchImage};
use crate::patch_nso::emit::StubCtx;

/// One build-ID gated `FRAME_STEP` entry.
pub struct FrameStepEntry {
    pub title_id: &'static str,
    pub build_id: &'static str,
    pub name: &'static str,
    pub emit: fn(&mut StubCtx<'_, '_>) -> Result<()>,
}

/// One build-ID gated `STUBS` entry (no frame-step state page).
pub struct StubEntry {
    pub title_id: &'static str,
    pub build_id: &'static str,
    pub name: &'static str,
    pub emit: fn(&mut StubCtx<'_, '_>) -> Result<()>,
}

/// Complete-function fingerprint spec for `MATCH_FRAME_STEP` / `MATCH_STUBS`.
#[derive(Debug, Clone, Copy)]
pub struct FnSpec {
    pub size: usize,
    pub fingerprints: &'static [&'static str],
}

/// Validator callback for `Calls`-anchored match stubs.
pub type CallsFindFn = fn(&MatchImage<'_>, usize) -> std::result::Result<(usize, u32), MatchError>;

/// Anchor strategy for a matched stub or frame-step rule.
pub enum MatchStubAnchor {
    Fingerprint(FnSpec),
    Calls {
        symbol: &'static str,
        find: CallsFindFn,
    },
    Custom(fn(&mut MatchImage<'_>) -> std::result::Result<LocatedPayload, MatchError>),
}

/// Payload produced by matching a `MatchStubEntry`.
#[derive(Debug, Clone, Default)]
pub struct LocatedPayload {
    pub base: usize,
    pub others: BTreeMap<String, Option<usize>>,
    /// Optional Hades II `(offset, rd)` pair.
    pub size_pair: Option<(usize, u32)>,
    /// Optional Minecraft Dungeons II located state.
    pub mcd2: Option<t0100a7c01b792000::Mcd2Found>,
}

/// One profile-scoped `MATCH_FRAME_STEP` or `MATCH_STUBS` rule.
pub struct MatchStubEntry {
    pub title_id: &'static str,
    pub module: &'static str,
    pub name: &'static str,
    pub is_frame_step: bool,
    pub fps_required: bool,
    pub anchor: MatchStubAnchor,
    pub others: &'static [(&'static str, FnSpec)],
    pub emit: fn(&mut StubCtx<'_, '_>, &LocatedPayload) -> Result<()>,
}

/// Sorted list of all titles that have procedural hooks.
pub const PROCEDURAL_TITLE_IDS: &[&str] = &[
    "01000A10041EA000",
    "01002B00111A2000",
    "01002C9022770000",
    "0100453019AA8000",
    "01006BB00C6F0000",
    "01007300020FA000",
    "01007A2027548000",
    "01007EF00011E000",
    "01008C8012920000",
    "01008CF01BAAC000",
    "01008DD013200000",
    "010093801237C000",
    "010099801C4FA001",
    "0100A00019DE0000",
    "0100A7C01B792000",
    "0100A8E016236000",
    "0100D2D0190A4000",
    "0100D5B026844000",
    "0100E5D00CC0C000",
    "0100ECD018EBE000",
    "0100F2C0115B6000",
    "0400486024DEC000",
];

/// All build-ID gated `FRAME_STEP` entries.
pub const FRAME_STEPS: &[FrameStepEntry] = &[
    FrameStepEntry {
        title_id: "01000A10041EA000",
        build_id: "0c0cac3fcf0f0beb9dcf79cb68e30739",
        name: "3D render scale override in BSGraphics::State::UpdateDynamicResolution (DM_RENDER_SCALE)",
        emit: frame_steps_simple::emit_skyrim_render_scale,
    },
    FrameStepEntry {
        title_id: "01002B00111A2000",
        build_id: "c3cf52bf2b05d7310884971b50bcccb8",
        name: "60 fps frame step on 1.3.0 (KIDS frame task, frame-rate block and event cutscene counters)",
        emit: frame_steps_matched::emit_aoc_130,
    },
    FrameStepEntry {
        title_id: "01002C9022770000",
        build_id: "4cabd528adbc28e8f35ec047c0abc4cd",
        name: "3D render scale (DM_RENDER_SCALE) and optional post-processing toggle (DM_TR1_NO_POSTFX)",
        emit: frame_steps_simple::emit_trails_1st_chapter,
    },
    FrameStepEntry {
        title_id: "01006BB00C6F0000",
        build_id: "909e904af78ac1b8deefe97ab2ccdb51",
        name: "3D render scale (DM_RENDER_SCALE) and optional post-processing toggle (DM_LA_NO_POSTFX)",
        emit: frame_steps_simple::emit_links_awakening,
    },
    FrameStepEntry {
        title_id: "01007300020FA000",
        build_id: "4b159f0f7a360669738390ee8657b4f0",
        name: "60 fps frame step (112 sites)",
        emit: t01007300020fa000::emit_frame_step,
    },
    FrameStepEntry {
        title_id: "01007A2027548000",
        build_id: "8e4e0e0b4d5d763c5c18efb5a6310fe4",
        name: "3D render scale (DM_RENDER_SCALE) and 9 live post-processing toggles (DM_TR2_NO_*) with NO_FSTEP",
        emit: frame_steps_simple::emit_trails_2nd_chapter,
    },
    FrameStepEntry {
        title_id: "01007EF00011E000",
        build_id: "cd57b23fa4bbad65803d9788c01821ee",
        name: "60 fps frame step and render scale (ksys::VFR)",
        emit: frame_steps_simple::emit_botw,
    },
    FrameStepEntry {
        title_id: "01008CF01BAAC000",
        build_id: "9f221e1afa65ba5443e955158ab97da8",
        name: "3D render scale (DM_RENDER_SCALE) and optional live graphics toggles (DM_EOW_NO_DOF/BLOOM/SSAO/FXAA/SSR)",
        emit: frame_steps_simple::emit_echoes_of_wisdom,
    },
    FrameStepEntry {
        title_id: "010093801237C000",
        build_id: "646761f643afebb379edd5e6a5151af2",
        name: "cutscene frame time from the game clock at a 60 fps target",
        emit: frame_steps_simple::emit_metroid_dread,
    },
    FrameStepEntry {
        title_id: "0100D5B026844000",
        build_id: "fde81dd4a0bef165765435c535342489",
        name: "3D render scale override at ScalableBufferManager::ResizeBuffers (DM_RENDER_SCALE)",
        emit: frame_steps_simple::emit_silver_pines,
    },
    FrameStepEntry {
        title_id: "0100ECD018EBE000",
        build_id: "0effe4af1dec3a7966b934d4a7c3d2bf",
        name: "frame step: the base clock steps by the host's vsyncs",
        emit: frame_steps_simple::emit_ttyd,
    },
    FrameStepEntry {
        title_id: "0400486024DEC000",
        build_id: "e0f3ccfaf50065ae4ea01eb5aeb13b1a",
        name: "frame step: the frame-rate controller's interval and fps from the host",
        emit: frame_steps_simple::emit_oot_switch2,
    },
];

/// All build-ID gated `STUBS` entries.
pub const STUBS: &[StubEntry] = &[
    StubEntry {
        title_id: "01000A10041EA000",
        build_id: "0c0cac3fcf0f0beb9dcf79cb68e30739",
        name: "shadow mask: zero fp_c3[4] (up to 16 bytes) before partial active-light fade fill",
        emit: stubs_simple::emit_skyrim_shadow_fade_zero,
    },
    StubEntry {
        title_id: "01008DD013200000",
        build_id: "11c33c7c2dbd3c5491841f67495c7ee8",
        name: "Unity's constant-buffer table locked on the shared device",
        emit: stubs_simple::emit_ori_registry_lock,
    },
    StubEntry {
        title_id: "0100E5D00CC0C000",
        build_id: "f04d4fe8bf580369c4a44a810645ece7",
        name: "guard particle GPU readback count and zero uninitialized particle state",
        emit: stubs_simple::emit_unravel_two_particles,
    },
];

/// All profile-scoped `MATCH_FRAME_STEP` and `MATCH_STUBS` entries.
pub static MATCH_STUBS: &[MatchStubEntry] = &[
    MatchStubEntry {
        title_id: "01000A10041EA000",
        module: "main",
        name: "keep startup input and file I/O outside the Havok router table",
        is_frame_step: false,
        fps_required: false,
        anchor: MatchStubAnchor::Fingerprint(FnSpec {
            size: 864,
            fingerprints: &["3cacce1d53cede34e974d96b9862d7ce30edce8969c17358b392ca1c18583d7d"],
        }),
        others: &[
            (
                "game startup",
                FnSpec {
                    size: 6164,
                    fingerprints: &[
                        "044ca04724bdb8103c3dd107310f41ec7ec81f0f323771a5d2b3b84dd928a877",
                    ],
                },
            ),
            (
                "input singleton initializer",
                FnSpec {
                    size: 252,
                    fingerprints: &[
                        "62360440d22409d9aea11a473be76ebd7909a90bb1fcad529bbde067378708b7",
                    ],
                },
            ),
        ],
        emit: stubs_simple::emit_skyrim_havok_v0,
    },
    MatchStubEntry {
        title_id: "01000A10041EA000",
        module: "main",
        name: "keep startup input and file I/O outside the Havok router table",
        is_frame_step: false,
        fps_required: false,
        anchor: MatchStubAnchor::Fingerprint(FnSpec {
            size: 856,
            fingerprints: &["d38dcdd2abbcfd0c2a84bce18b3a72fa2e6074151c259827f9dcb5295cdf3947"],
        }),
        others: &[
            (
                "game startup",
                FnSpec {
                    size: 6760,
                    fingerprints: &[
                        "2c14c257b4994a5c5c2656956b50e6219229fc0fc42d88771eebf95c37577114",
                    ],
                },
            ),
            (
                "input singleton initializer",
                FnSpec {
                    size: 268,
                    fingerprints: &[
                        "411c3ef2f0cf0268d40416be0c16b16916b3802d19bd793b5fa6bfdf1efc6b68",
                    ],
                },
            ),
        ],
        emit: stubs_simple::emit_skyrim_havok_11404,
    },
    MatchStubEntry {
        title_id: "01002B00111A2000",
        module: "main",
        name:
            "60 fps frame step: the KIDS frame task, frame-rate block and event cutscene counters",
        is_frame_step: true,
        fps_required: false,
        anchor: MatchStubAnchor::Fingerprint(FnSpec {
            size: 4216,
            fingerprints: &["e87daa5f570f160ba7e99afcba49df5990cf4cfcc30695508b88cf376205ada7"],
        }),
        others: &[
            (
                "nnMain",
                FnSpec {
                    size: 14912,
                    fingerprints: &[
                        "c88e49226856f8138690a6a65ebfd180026ee2bc8c9d739a79690e8be551067a",
                    ],
                },
            ),
            (
                "scene update",
                FnSpec {
                    size: 2952,
                    fingerprints: &[
                        "f1e25dd607f97a1e6636a9efc3b3d8dd1c658e3e5ac861eef6ca171692a881c8",
                    ],
                },
            ),
            (
                "frame-rate block writer",
                FnSpec {
                    size: 124,
                    fingerprints: &[
                        "4109c2f920af61b6779eb03a7a6df9c118b1e123a90de9b3aa48d00c41979f4c",
                    ],
                },
            ),
        ],
        emit: frame_steps_matched::emit_aoc_matched,
    },
    MatchStubEntry {
        title_id: "0100453019AA8000",
        module: "main",
        name: "camera angular integration uses elapsed time",
        is_frame_step: false,
        fps_required: true,
        anchor: MatchStubAnchor::Fingerprint(FnSpec {
            size: 2780,
            fingerprints: &[
                "42a7fb59ce3cc9292102bfb463f9e4a56886e88a998ad8f14999767331b9fb72",
                "5d789f70bf12105dd2ae10c6822b8d840055330e9db6893271e4b56349d14c83",
            ],
        }),
        others: &[
            (
                "interval setter",
                FnSpec {
                    size: 32,
                    fingerprints: &[
                        "5b3276a0309456b63d7a5ebf4477d5b4249b49b769e9033d540beb29823345ce",
                    ],
                },
            ),
            (
                "elapsed seconds",
                FnSpec {
                    size: 32,
                    fingerprints: &[
                        "4aa168a4c43f8e25311f1983d975a58457ab41b00497892fc6cf433e1a54bd97",
                    ],
                },
            ),
            (
                "clamped task step",
                FnSpec {
                    size: 224,
                    fingerprints: &[
                        "8480c574e5a54f7e9f79b72a4e903daade2896eaa663a517666edb968d013f03",
                    ],
                },
            ),
        ],
        emit: stubs_simple::emit_xcx_camera_step,
    },
    MatchStubEntry {
        title_id: "01008C8012920000",
        module: "main",
        name: "s2 1-frame pipelined visibility readback",
        is_frame_step: false,
        fps_required: false,
        anchor: MatchStubAnchor::Fingerprint(FnSpec {
            size: 14080,
            fingerprints: &["3b081773bdcd0dc7a1deb9c6773cf2ae5411834a6ce427b651fc1101feb82055"],
        }),
        others: &[],
        emit: t01008c8012920000::emit_dl_s2_pipeline,
    },
    MatchStubEntry {
        title_id: "010099801C4FA001",
        module: "main",
        name: "render-thread synchronization",
        is_frame_step: false,
        fps_required: false,
        anchor: MatchStubAnchor::Fingerprint(FnSpec {
            size: 0x1a4,
            fingerprints: &["2784f9a010822523817f5275051321a25e2c39726a8eb29234607c718a4ad0bf"],
        }),
        others: &[
            (
                "wait_render",
                FnSpec {
                    size: 0x70,
                    fingerprints: &[
                        "056a63c16f229c5deb43f2d94e33129a54436e7c7caed748206575279030bc08",
                    ],
                },
            ),
            (
                "render_thread",
                FnSpec {
                    size: 0xa4,
                    fingerprints: &[
                        "25ba2e18e9ae036f75d547cd9c5abdbff1b808f9fd1f1b18ab733112274587a2",
                    ],
                },
            ),
            (
                "nn_signal_event",
                FnSpec {
                    size: 0x4,
                    fingerprints: &[
                        "bfe9eaa0c2306b5d6587fd01d26d9973b0ea716c9d567f46c5a561bebe4b4556",
                    ],
                },
            ),
            (
                "nn_wait_event",
                FnSpec {
                    size: 0x4,
                    fingerprints: &[
                        "31dfee1fbfc85e7c39007e4fe42e9f5421efbf4f37a1bf5afcac7902077e04fd",
                    ],
                },
            ),
            (
                "nn_clear_event",
                FnSpec {
                    size: 0x4,
                    fingerprints: &[
                        "955a92d0347d4ef7fc50ddcf472976c4985cc68888fee32c659c0a11f15f8cde",
                    ],
                },
            ),
        ],
        emit: stubs_simple::emit_mgs_pw_sync,
    },
    MatchStubEntry {
        title_id: "0100A00019DE0000",
        module: "main",
        name: "render size from the host's render scale",
        is_frame_step: true,
        fps_required: false,
        anchor: MatchStubAnchor::Calls {
            symbol: "_ZN2nn2vi11CreateLayerEPPNS0_5LayerEPNS0_7DisplayE",
            find: frame_steps_matched::find_hades2_size,
        },
        others: &[],
        emit: frame_steps_matched::emit_hades2_render_size,
    },
    MatchStubEntry {
        title_id: "0100A7C01B792000",
        module: "main",
        name: "offline skin verification skips empty entitlement set",
        is_frame_step: false,
        fps_required: false,
        anchor: MatchStubAnchor::Custom(t0100a7c01b792000::locate_verify_offline_skins),
        others: &[],
        emit: t0100a7c01b792000::emit_verify_offline_skins,
    },
    MatchStubEntry {
        title_id: "0100A8E016236000",
        module: "main",
        name: "BaseSystem initialization precedes Info setup",
        is_frame_step: false,
        fps_required: false,
        anchor: MatchStubAnchor::Fingerprint(FnSpec {
            size: 248,
            fingerprints: &["0904214804ff466cc9a0d9911656bb8888f89d08a9b5819b4709f696b8bdceca"],
        }),
        others: &[
            (
                "execute and wait",
                FnSpec {
                    size: 208,
                    fingerprints: &[
                        "436e2422d30d906519630af2c9f3da3e7019c30f23d692d5246b39d5f6217494",
                    ],
                },
            ),
            (
                "task runner",
                FnSpec {
                    size: 672,
                    fingerprints: &[
                        "6d177ae833a2260661809aeee11c69454659857235deed9000bfc44a9ec33913",
                    ],
                },
            ),
        ],
        emit: stubs_simple::emit_dream_buffet_init,
    },
    MatchStubEntry {
        title_id: "0100D2D0190A4000",
        module: "main",
        name: "Storm Connections native 60 fps, logo clock and stage selection",
        is_frame_step: false,
        fps_required: false,
        anchor: MatchStubAnchor::Fingerprint(FnSpec {
            size: 0x84,
            fingerprints: &["9360b4273612d020f51a17c8d83586f56e3a7019f5458502319fc286de67ab82"],
        }),
        others: &[
            (
                "startup",
                FnSpec {
                    size: 0x6b0,
                    fingerprints: &[
                        "61cf6b2894ec2b9534e760da03618c5791d6af5dce9eb1b7c6d2ff3705cc49b5",
                    ],
                },
            ),
            (
                "boot logo",
                FnSpec {
                    size: 0x26c,
                    fingerprints: &[
                        "5da3e438c2f6d903435b26b7dca209cc36db10db9c1732afdce5a23443affc75",
                    ],
                },
            ),
            (
                "stage update",
                FnSpec {
                    size: 0xf0,
                    fingerprints: &[
                        "d87669931f99aa387792cdb941231fb12aa5c77d7aca9267bd66e0edc09f01e4",
                    ],
                },
            ),
            (
                "rate setter",
                FnSpec {
                    size: 0x48,
                    fingerprints: &[
                        "5293869774ef36c9264d85b8261a63a485f126c54852ffebbdea9a57e9eb2297",
                    ],
                },
            ),
        ],
        emit: stubs_simple::emit_storm_connections_100,
    },
    MatchStubEntry {
        title_id: "0100D2D0190A4000",
        module: "main",
        name: "Storm Connections native 60 fps, logo clock and stage selection",
        is_frame_step: false,
        fps_required: false,
        anchor: MatchStubAnchor::Fingerprint(FnSpec {
            size: 0x88,
            fingerprints: &["7841b114eb4f8a1402ece46880babedcc5482e19d2ede52f7df1686baca0b43a"],
        }),
        others: &[
            (
                "startup",
                FnSpec {
                    size: 0x6e8,
                    fingerprints: &[
                        "66578e3a3d7668cfed8b6b70be56c42c84de80b6e9f5b89729f48d1b14589795",
                    ],
                },
            ),
            (
                "boot logo",
                FnSpec {
                    size: 0x2a0,
                    fingerprints: &[
                        "30ce5bb479803251ce6ac0c5b70830915fcbbc6fe5f49e8506becdef2a37ea60",
                    ],
                },
            ),
            (
                "stage update",
                FnSpec {
                    size: 0x138,
                    fingerprints: &[
                        "41d7f9f82eac05025a8f670f9afaa604ebc4c61c2d74b98bb264a84d5b8e7755",
                    ],
                },
            ),
            (
                "rate setter",
                FnSpec {
                    size: 0x48,
                    fingerprints: &[
                        "5293869774ef36c9264d85b8261a63a485f126c54852ffebbdea9a57e9eb2297",
                    ],
                },
            ),
        ],
        emit: stubs_simple::emit_storm_connections_171,
    },
    MatchStubEntry {
        title_id: "0100F2C0115B6000",
        module: "main",
        name: "60 fps frame step and render scale",
        is_frame_step: true,
        fps_required: false,
        anchor: MatchStubAnchor::Fingerprint(FnSpec {
            size: 664,
            fingerprints: &["568aa53f9c6cfb840d42343952d0607b8f591bd03371888da644cbff748c16a1"],
        }),
        others: &[
            (
                "game step reader 1",
                FnSpec {
                    size: 856,
                    fingerprints: &[
                        "7bdc3508ead27be8afedb9ae131f5b84787fd8554014d7a84cffa445dfff560a",
                    ],
                },
            ),
            (
                "game step reader 2",
                FnSpec {
                    size: 2076,
                    fingerprints: &[
                        "52c8386b11109040366aa12d2bc2495893b58acd0eab2b1e8fbd603654ca0814",
                    ],
                },
            ),
            (
                "menu fade",
                FnSpec {
                    size: 956,
                    fingerprints: &[
                        "ae7e76274536fcebaad185597bf35b805cc25290e73893eb1759627154390244",
                    ],
                },
            ),
            (
                "swapchain argument",
                FnSpec {
                    size: 2236,
                    fingerprints: &[
                        "06b4cd07e8d1b00273acd822e623077bb88368e4b85183f7ee5d0f279fee1c35",
                    ],
                },
            ),
            (
                "view render size",
                FnSpec {
                    size: 504,
                    fingerprints: &[
                        "dbff3ac3e5a0cef5da139724cdb066bbff275cbe476afe82b1025246cbd7c18f",
                    ],
                },
            ),
        ],
        emit: frame_steps_matched::emit_totk_matched,
    },
];

pub fn frame_step_for(build_id: &str) -> Option<&'static FrameStepEntry> {
    FRAME_STEPS.iter().find(|e| e.build_id == build_id)
}

pub fn stub_for(build_id: &str) -> Option<&'static StubEntry> {
    STUBS.iter().find(|e| e.build_id == build_id)
}

pub fn has_match_frame_step(profile: &str, module: &str) -> bool {
    MATCH_STUBS
        .iter()
        .any(|e| e.is_frame_step && e.title_id == profile && e.module == module)
}

pub fn has_fps_required_match_stub(profile: &str, module: &str) -> bool {
    MATCH_STUBS
        .iter()
        .any(|e| !e.is_frame_step && e.fps_required && e.title_id == profile && e.module == module)
}

/// Locate the unique matching `MATCH_FRAME_STEP` or `MATCH_STUBS` rule for `(profile, module_name)`.
pub fn locate_match_stub(
    module: &mut MatchImage<'_>,
    profile: &str,
    module_name: &str,
    is_frame_step: bool,
    log: &LogSink,
) -> Option<(&'static MatchStubEntry, LocatedPayload)> {
    let rules: Vec<&'static MatchStubEntry> = MATCH_STUBS
        .iter()
        .filter(|e| {
            e.is_frame_step == is_frame_step && e.title_id == profile && e.module == module_name
        })
        .collect();
    if rules.is_empty() {
        return None;
    }
    let name = rules[0].name;
    let mut found: Vec<(usize, &'static MatchStubEntry, LocatedPayload)> = Vec::new();
    let mut misses: Vec<String> = Vec::new();
    for (idx, rule) in rules.iter().enumerate() {
        let res = match &rule.anchor {
            MatchStubAnchor::Fingerprint(spec) => {
                let fps: Vec<String> = spec.fingerprints.iter().map(|s| (*s).to_owned()).collect();
                module.locate(spec.size, &fps).map(|base| LocatedPayload {
                    base,
                    ..LocatedPayload::default()
                })
            }
            MatchStubAnchor::Calls { symbol, find } => {
                let callers = module.callers(symbol);
                if callers.len() != 1 {
                    Err(MatchError(format!(
                        "{} functions call {symbol} (need one)",
                        callers.len()
                    )))
                } else if let Some((&fn_s, _)) = callers.iter().next() {
                    find(module, fn_s).map(|pair| LocatedPayload {
                        base: fn_s,
                        size_pair: Some(pair),
                        ..LocatedPayload::default()
                    })
                } else {
                    Err(MatchError(format!("no caller for {symbol}")))
                }
            }
            MatchStubAnchor::Custom(loc) => loc(module),
        };
        match res {
            Ok(payload) => found.push((idx + 1, *rule, payload)),
            Err(e) => misses.push(e.0),
        }
    }
    if found.len() != 1 {
        let kind = if is_frame_step { "frame step" } else { "stub" };
        let why = if !found.is_empty() {
            format!("{} implementations match (need exactly one)", found.len())
        } else {
            misses.join("; ")
        };
        let _ = log.emit_red(&format!("{kind} '{name}' skipped: {why}"));
        return None;
    }
    let (i, rule, mut payload) = found.remove(0);
    let kind = if is_frame_step { "frame step" } else { "stub" };
    let suffix = if rules.len() > 1 {
        format!(" (implementation {i} of {})", rules.len())
    } else {
        String::new()
    };
    let _ = log.emit_line(&format!(
        "{kind} '{name}': matched the function at {:#x}{suffix}",
        payload.base
    ));
    for &(label, spec) in rule.others {
        let fps: Vec<String> = spec.fingerprints.iter().map(|s| (*s).to_owned()).collect();
        match module.locate(spec.size, &fps) {
            Ok(at) => {
                let _ = log.emit_line(&format!("{kind} '{name}': {label} at {at:#x}"));
                payload.others.insert(label.to_owned(), Some(at));
            }
            Err(e) => {
                let _ = log.emit_red(&format!("{kind} '{name}': {label} left out: {}", e.0));
                payload.others.insert(label.to_owned(), None);
            }
        }
    }
    Some((rule, payload))
}
