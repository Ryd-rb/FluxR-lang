use fluxr::{game_api::Owner, native_runtime::asset_data::Format};
use fluxr_game_host::assets::{Assets, Budget, Source, Status};
use std::{
    future::Future,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    task::{Context, Poll, Wake, Waker},
    time::{Duration, Instant},
};
static NEXT: AtomicU64 = AtomicU64::new(1);
pub fn root() -> PathBuf {
    let root = PathBuf::from(
        std::env::var_os("FLUXR_GAME_TEST_ROOT").expect("external FLUXR_GAME_TEST_ROOT"),
    );
    assert!(root.is_absolute() && !root.starts_with(env!("CARGO_MANIFEST_DIR")));
    let root = root.join(format!(
        "assets-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&root).unwrap();
    root
}
pub fn owner(world: &str) -> Owner {
    Owner {
        session_id: "asset_session".into(),
        world_id: world.into(),
        resource_generation: 1,
    }
}
pub fn pipeline(root: &std::path::Path, world: &str, budget: Budget, device: bool) -> Assets {
    Assets::new(owner(world), root.to_owned(), budget, device).unwrap()
}
pub fn source(path: &str, format: Format) -> Source {
    Source {
        path: path.into(),
        format,
        clips: vec![],
        anchors: vec![],
        semantic: false,
    }
}
struct Noop;
impl Wake for Noop {
    fn wake(self: Arc<Self>) {}
}
pub fn ready<F: Future>(future: F) -> F::Output {
    let waker = Waker::from(Arc::new(Noop));
    let mut context = Context::from_waker(&waker);
    let mut future = std::pin::pin!(future);
    match future.as_mut().poll(&mut context) {
        Poll::Ready(result) => result,
        Poll::Pending => panic!("native boundary unexpectedly yielded"),
    }
}
pub fn wait(assets: &mut Assets, ticket: fluxr::game_api::Handle) -> Status {
    let start = Instant::now();
    loop {
        ready(assets.publish_boundary()).unwrap();
        let status = assets.receipt(ticket).unwrap().status;
        if status != Status::Loading {
            return status;
        }
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(1));
    }
}
/// A triangle GLB with a material edit; no visual/image assertions.
pub fn glb(tint: f32, count: usize) -> Vec<u8> {
    let mut data: Vec<u8> = [-0.8f32, -0.8, 0., 0.8, -0.8, 0., 0., 0.8, 0.]
        .iter()
        .flat_map(|f| f.to_le_bytes())
        .collect();
    data.extend_from_slice(PNG);
    while data.len() % 4 != 0 {
        data.push(0);
    }
    let mut json=serde_json::to_vec(&serde_json::json!({"asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0]}],"nodes":[{"mesh":0}],"buffers":[{"byteLength":data.len()}],"bufferViews":[{"buffer":0,"byteOffset":0,"byteLength":36},{"buffer":0,"byteOffset":36,"byteLength":PNG.len()}],"images":[{"bufferView":1,"mimeType":"image/png"}],"textures":[{"source":0}],"accessors":[{"bufferView":0,"componentType":5126,"count":count,"type":"VEC3","min":[-0.8,-0.8,0.],"max":[0.8,0.8,0.]}],"materials":[{"pbrMetallicRoughness":{"baseColorFactor":[tint,0.3,0.5,1.0],"baseColorTexture":{"index":0}}}],"meshes":[{"primitives":[{"attributes":{"POSITION":0},"material":0}]}]})).unwrap();
    while json.len() % 4 != 0 {
        json.push(b' ');
    }
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"glTF");
    bytes.extend_from_slice(&2u32.to_le_bytes());
    bytes.extend_from_slice(&((28 + json.len() + data.len()) as u32).to_le_bytes());
    bytes.extend_from_slice(&(json.len() as u32).to_le_bytes());
    bytes.extend_from_slice(b"JSON");
    bytes.extend_from_slice(&json);
    bytes.extend_from_slice(&(data.len() as u32).to_le_bytes());
    bytes.extend_from_slice(b"BIN\0");
    bytes.extend_from_slice(&data);
    bytes
}
pub fn wav(frames: usize) -> Vec<u8> {
    let size = frames * 4;
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&((36 + size) as u32).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&3u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&44100u32.to_le_bytes());
    bytes.extend_from_slice(&(44100u32 * 4).to_le_bytes());
    bytes.extend_from_slice(&4u16.to_le_bytes());
    bytes.extend_from_slice(&32u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&(size as u32).to_le_bytes());
    for i in 0..frames {
        bytes.extend_from_slice(&((i as f32 * 0.1).sin() * 0.02).to_le_bytes());
    }
    bytes
}
// Tiny supported PNG asset, used only to exercise admission and device readiness.
pub const PNG: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 4, 0,
    0, 0, 181, 28, 12, 2, 0, 0, 0, 11, 73, 68, 65, 84, 120, 218, 99, 252, 255, 31, 0, 3, 3, 2, 0,
    239, 162, 167, 91, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
];
pub fn fixture(root: &std::path::Path) {
    std::fs::write(root.join("mesh.glb"), glb(0.7, 3)).unwrap();
    std::fs::write(root.join("texture.png"), PNG).unwrap();
    std::fs::write(root.join("sound.wav"), wav(441)).unwrap();
    std::fs::write(
        root.join("tone.ogg"),
        include_bytes!("../../examples/asset-fixture/tone.ogg"),
    )
    .unwrap();
}

pub fn game_source() -> String {
    include_str!("../../examples/minimal/game.fluxr")
        .replace("enum Draw 8", "rec Placement 6 asset int at record Point yaw int scale int ground bool light record Point\nenum Draw 9")
        .replace("Overlay none", "Overlay none Mesh record Placement")
        .replace("wrap Draw Box new Box 3 new Point 3 rem state 2 0 0 new Point 3 1 1 1 1084293119", "wrap Draw Mesh new Placement 6 0 new Point 3 0 0 0 0 1000000 false new Point 3 1 1 1")
        .replace("le 2 state","false")
}
