// Bringing one library up to date, the way the desktop app does it when a folder opens, one step after
// the other: index the files, thumbnails and video frames, faces, eyes and focus, smart search, and
// captions when a caption model is configured. Every step only does what is still missing.
use crate::host::ServerHost;
use crate::settings;
use lumina_core::host::{Host, SharedHost};
use lumina_core::types::PhotoItem;
use lumina_core::{ai, clip, db, face_engine, face_ort, face_quality, face_review, face_scan, photo_meta, scan, thumbs};
use serde_json::Value as JsonValue;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::broadcast::{error::RecvError, Receiver};

pub struct Pipeline {
    pub host: Arc<ServerHost>,
}

// Waits for `event` with a payload that `finished` accepts (events from before the subscription are missed,
// so subscribe before starting the step). The channel drops the oldest events when this end falls behind, and
// the one waited for can be among them: then `running` says whether the work is still going, so a lost event
// never leaves the pipeline waiting for good.
async fn wait_for(rx: &mut Receiver<(String, JsonValue)>, event: &str, finished: impl Fn(&JsonValue) -> bool, running: impl Fn() -> bool) {
    loop {
        match rx.recv().await {
            Ok((name, payload)) if name == event && finished(&payload) => return,
            Err(RecvError::Closed) => return,
            Err(RecvError::Lagged(missed)) if !running() => {
                println!("[library] missed {missed} events, {event} among them: the work is done, carrying on");
                return;
            }
            _ => {}
        }
    }
}

fn done(p: &JsonValue) -> bool {
    p["done"].as_bool() == Some(true)
}

// Work asked for from the admin page. The serve loop runs it between its own passes, one job at a time, so
// it never races the watcher's updates for the GPU or the engine's process-wide job flags.
#[derive(Clone, Debug)]
pub enum Job {
    // Walk the library again, and do whatever is missing after (as on a change in the folder)
    Update(String),
    Faces(String),
    SmartSearch(String),
    Captions(String),
    // Queued when the caption hours start: skipped when its turn comes after they ended
    NightCaptions(String),
    // Name the faces that clear the auto-match setting (queued when an admin changes it)
    AutoMatch,
}

impl Job {
    pub fn parse(kind: &str, root: String) -> Result<Job, String> {
        match kind {
            "rescan" => Ok(Job::Update(root)),
            "faces" => Ok(Job::Faces(root)),
            "smart_search" => Ok(Job::SmartSearch(root)),
            "captions" => Ok(Job::Captions(root)),
            other => Err(format!("Unknown job \"{other}\": rescan, faces, smart_search or captions")),
        }
    }

    pub fn describe(&self) -> String {
        match self {
            Job::Update(r) => format!("Rescan of {r}"),
            Job::Faces(r) => format!("Face scan of {r}"),
            Job::SmartSearch(r) => format!("Smart search index of {r}"),
            Job::Captions(r) => format!("Captions for {r}"),
            Job::NightCaptions(r) => format!("Captions for {r} (caption hours)"),
            Job::AutoMatch => "Auto-matching faces".to_string(),
        }
    }
}

// What the pipeline is doing and what waits: the admin page shows it
#[derive(Default)]
pub struct Board {
    pub current: Option<String>,
    pub queued: Vec<String>,
}

pub struct Jobs {
    // The caption model the pipeline uses (shown on the admin page)
    pub caption_model: std::sync::Mutex<Option<String>>,
    sender: tokio::sync::mpsc::UnboundedSender<Job>,
    receiver: std::sync::Mutex<Option<tokio::sync::mpsc::UnboundedReceiver<Job>>>,
    pub board: std::sync::Mutex<Board>,
}

impl Default for Jobs {
    fn default() -> Jobs {
        let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
        Jobs { caption_model: Default::default(), sender, receiver: std::sync::Mutex::new(Some(receiver)), board: Default::default() }
    }
}

impl Jobs {
    pub fn set_caption_model(&self, model: Option<String>) {
        *self.caption_model.lock().unwrap() = model;
    }

    pub fn queue(&self, job: Job) -> Result<(), String> {
        self.board.lock().unwrap().queued.push(job.describe());
        self.sender.send(job).map_err(|_| "The server isn't running its pipeline (start it with `serve`)".to_string())
    }

    // The serve loop takes the receiving end once
    pub fn take_receiver(&self) -> Option<tokio::sync::mpsc::UnboundedReceiver<Job>> {
        self.receiver.lock().unwrap().take()
    }

    pub fn started(&self, what: String) {
        let mut board = self.board.lock().unwrap();
        if let Some(i) = board.queued.iter().position(|q| *q == what) {
            board.queued.remove(i);
        }
        board.current = Some(what);
    }

    pub fn finished(&self) {
        self.board.lock().unwrap().current = None;
    }
}

impl Pipeline {
    fn shared(&self) -> SharedHost {
        self.host.clone()
    }

    // Read each time: the admin page can change it while the server runs
    fn caption_model(&self) -> Option<String> {
        self.host.jobs.caption_model.lock().unwrap().clone()
    }

    // Runs one job from the admin page
    pub async fn run(&self, job: Job) -> Result<(), String> {
        let jobs = &self.host.jobs;
        jobs.started(job.describe());
        let result = match &job {
            Job::Update(root) => self.update_library(root).await,
            Job::Faces(root) => {
                let photos = scan::list_library(self.shared(), root.clone()).await?;
                self.make_room_for_onnx().await;
                self.faces(root, &photos).await
            }
            Job::SmartSearch(root) => {
                self.make_room_for_onnx().await;
                self.smart_search(root).await
            }
            Job::Captions(root) => {
                let photos = scan::list_library(self.shared(), root.clone()).await?;
                self.captions(root, &photos).await
            }
            Job::NightCaptions(root) if captions_allowed_now() => {
                let photos = scan::list_library(self.shared(), root.clone()).await?;
                self.captions(root, &photos).await
            }
            Job::NightCaptions(_) => Ok(()),
            Job::AutoMatch => self.auto_match().await,
        };
        jobs.finished();
        result
    }

    // One GPU for both: the caption model (6+ GB) and the face and smart search models (1-3 GB) take turns
    // rather than squeezing each other, which left Ollama with half its layers on the CPU
    async fn make_room_for_onnx(&self) {
        if self.caption_model().is_none() {
            return;
        }
        match ai::unload_loaded_models().await {
            Ok(models) if !models.is_empty() => println!("[library] unloaded {} from Ollama", models.join(", ")),
            Ok(_) => {}
            Err(e) => println!("[library] Ollama: {e}"),
        }
    }

    pub async fn update_library(&self, root: &str) -> Result<(), String> {
        let started = Instant::now();
        self.host.jobs.started(format!("Update of {root}"));
        let result = self.update_steps(root).await;
        self.host.jobs.finished();
        if result.is_ok() {
            println!("[library] {root}: up to date ({:.1} s)", started.elapsed().as_secs_f64());
        }
        result
    }

    async fn update_steps(&self, root: &str) -> Result<(), String> {
        println!("[library] {root}: indexing");
        let photos = scan::scan_folder(self.shared(), root.to_string(), None).await?;
        // The watcher's event went out before the new files were indexed: windows that listed the library
        // then list it again now (the serve loop takes no notice of what an update sends)
        self.host.library_indexed(root);
        while thumbs::thumbnail_passes_running() {
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        self.make_room_for_onnx().await;
        self.faces(root, &photos).await?;
        self.backed_up_names().await?;
        self.auto_match().await?;
        self.smart_search(root).await?;
        // With caption hours set, the photos that came in wait for the night (keep_caption_hours)
        if self.caption_model().is_some() && captions_allowed_now() {
            self.captions(root, &photos).await?;
        }
        Ok(())
    }

    // Faces that clear the auto-match setting get their names (every library: the setting is the server's)
    pub async fn auto_match(&self) -> Result<(), String> {
        let Some(percent) = face_review::matching_settings(&*self.host).auto_match else {
            return Ok(());
        };
        let matched = face_review::auto_match_faces(self.shared(), percent, None).await?;
        if matched.faces > 0 {
            let people: Vec<String> = matched.people.iter().map(|(name, n)| format!("{name} {n}")).collect();
            println!("[faces] auto-matched {} faces at {percent}%: {}", matched.faces, people.join(", "));
            self.host.emit_value("photos-changed", serde_json::json!({ "hashes": matched.hashes, "by": "server", "origin": "" }));
            self.host.emit_value("people-changed", serde_json::json!({ "by": "server", "origin": "" }));
        }
        Ok(())
    }

    // Names a device backed up for faces the server hadn't found yet go on now that it has looked
    async fn backed_up_names(&self) -> Result<(), String> {
        let host = self.host.clone();
        let named = tokio::task::spawn_blocking(move || photo_meta::apply_waiting_faces(&mut db::open_global_db(&*host)?))
            .await
            .map_err(|e| e.to_string())??;
        if !named.is_empty() {
            println!("[library] backed-up names on the faces of {} photos", named.len());
            self.host.emit_value("photos-changed", serde_json::json!({ "hashes": named, "by": "server", "origin": "" }));
            self.host.emit_value("people-changed", serde_json::json!({ "by": "server", "origin": "" }));
        }
        Ok(())
    }

    // Faces in what hasn't been scanned with the current engine, then eyes and focus
    async fn faces(&self, root: &str, photos: &[PhotoItem]) -> Result<(), String> {
        // A Live Photo's clip is shown and scanned with its photo
        let live_clips: HashSet<&str> =
            photos.iter().filter(|p| p.live_photo_hash.is_some()).map(|p| p.hash.as_str()).collect();
        let in_library: HashSet<&str> = photos.iter().map(|p| p.hash.as_str()).collect();
        let unscanned: Vec<String> = {
            let conn = db::open_global_db(&*self.host)?;
            let mut stmt = conn
                .prepare("SELECT hash FROM photos WHERE COALESCE(faces_engine, '') != ?1 AND COALESCE(damaged, 0) = 0")
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map([face_engine::FACE_ENGINE_V2], |r| r.get::<_, String>(0))
                .map_err(|e| e.to_string())?;
            rows.flatten()
                .filter(|h| in_library.contains(h.as_str()) && !live_clips.contains(h.as_str()))
                .collect()
        };
        if !unscanned.is_empty() {
            println!("[library] {root}: faces in {} photos and videos", unscanned.len());
            let mut rx = self.host.subscribe();
            face_scan::scan_library_faces_batch(self.shared(), unscanned).await?;
            wait_for(&mut rx, "face-scan-progress", done, || self.host.working_on("face-scan-progress")).await;
        }

        let mut rx = self.host.subscribe();
        if face_quality::measure_face_quality(self.shared(), root.to_string()).await? > 0 {
            wait_for(&mut rx, "face-quality-progress", done, || self.host.working_on("face-quality-progress")).await;
        }
        // "Who is this?" ready before anyone asks (the phone asks for every library, the web client per library);
        // a no-op when nothing changed since the groups were made
        face_review::keep_unknown_face_clusters_ready(self.shared(), vec![None, Some(root.to_string())]);
        Ok(())
    }

    async fn smart_search(&self, root: &str) -> Result<(), String> {
        let mut rx = self.host.subscribe();
        if clip::start_semantic_index(self.shared(), root.to_string()).await? > 0 {
            wait_for(&mut rx, "semantic-progress", |p| done(p) && p["stage"] == "index", clip::semantic_index_running).await;
        }
        Ok(())
    }

    // Captions for photos without one, when a caption model is configured
    async fn captions(&self, root: &str, photos: &[PhotoItem]) -> Result<(), String> {
        let Some(model) = &self.caption_model() else {
            return Err("No caption model is configured (caption_model, or LUMINA_CAPTION_MODEL)".into());
        };
        let uncaptioned: Vec<String> = photos
            .iter()
            .filter(|p| p.media_type != "video" && p.ai_caption.is_empty())
            .map(|p| p.hash.clone())
            .collect();
        if uncaptioned.is_empty() {
            return Ok(());
        }
        face_ort::release_models();
        println!("[library] {root}: captions for {} photos ({model})", uncaptioned.len());
        let summary = ai::run_caption_batch(self.shared(), uncaptioned, model.clone()).await?;
        if !summary.failures.is_empty() {
            println!("[library] {} captions failed, first: {}", summary.failures.len(), summary.failures[0].error);
        }
        Ok(())
    }
}

// ----------------- CAPTION HOURS -----------------
// The caption model fills most of the GPU for as long as it runs. With caption hours set (the admin page),
// photos that come in get their faces and smart search at once and their captions in the next window: the
// window's start queues captions for every library, and its end stops a batch still running and unloads the
// model, so the GPU is free for other work by day. Captions asked for on the admin page run at any hour.

fn in_window(hour: u32, (start, end): (u8, u8)) -> bool {
    let (start, end) = (start as u32, end as u32);
    match start.cmp(&end) {
        std::cmp::Ordering::Less => (start..end).contains(&hour),
        // Over midnight, as 22 to 6
        std::cmp::Ordering::Greater => hour >= start || hour < end,
        std::cmp::Ordering::Equal => true,
    }
}

pub fn captions_allowed_now() -> bool {
    match (settings::live().caption_hours, crate::disks::local_hour()) {
        (Some(hours), Some(hour)) => in_window(hour, hours),
        _ => true,
    }
}

pub fn keep_caption_hours(host: Arc<ServerHost>) {
    tokio::spawn(async move {
        let mut was_open = captions_allowed_now();
        loop {
            tokio::time::sleep(Duration::from_secs(60)).await;
            let open = captions_allowed_now();
            if open == was_open {
                continue;
            }
            was_open = open;
            if settings::live().caption_hours.is_none() || host.jobs.caption_model.lock().unwrap().is_none() {
                continue;
            }
            if open {
                println!("[library] caption hours: captions for what came in");
                let roots: Vec<String> = match db::open_global_db(&*host).and_then(|c| lumina_core::libraries::list(&c)) {
                    Ok(all) => settings::served(all).into_iter().map(|l| l.root).collect(),
                    Err(e) => {
                        eprintln!("[library] caption hours: {e}");
                        continue;
                    }
                };
                for root in roots {
                    let _ = host.jobs.queue(Job::NightCaptions(root));
                }
            } else {
                println!("[library] caption hours are over: stopping captions and unloading the model");
                ai::cancel_ai_analysis();
                tokio::time::sleep(Duration::from_secs(5)).await;
                if let Err(e) = ai::unload_loaded_models().await {
                    eprintln!("[library] Ollama: {e}");
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::in_window;

    #[test]
    fn caption_hours_work_over_midnight_too() {
        assert!(in_window(2, (2, 7)) && in_window(6, (2, 7)));
        assert!(!in_window(7, (2, 7)) && !in_window(1, (2, 7)) && !in_window(14, (2, 7)));
        assert!(in_window(23, (22, 6)) && in_window(0, (22, 6)) && in_window(5, (22, 6)));
        assert!(!in_window(6, (22, 6)) && !in_window(12, (22, 6)));
        assert!(in_window(12, (3, 3)));
    }
}
