#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod ptpip;

use eframe::egui;
use ptpip::{DeviceInfo, PhotoInfo, PtpIpClient};
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Nikon D750 Wi-Fi 照片傳輸工具")
            .with_inner_size([1020.0, 680.0])
            .with_min_inner_size([820.0, 520.0]),
        ..Default::default()
    };

    eframe::run_native(
        "Nikon D750 Wi-Fi 照片傳輸工具",
        options,
        Box::new(|cc| {
            setup_chinese_fonts(&cc.egui_ctx);
            Ok(Box::new(NikonWifiApp::new(cc.egui_ctx.clone())))
        }),
    )
}

fn setup_chinese_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let candidate_paths = [
        r"C:\Windows\Fonts\msjh.ttc",
        r"C:\Windows\Fonts\msjh.ttf",
        r"C:\Windows\Fonts\msyh.ttc",
        r"C:\Windows\Fonts\mingliu.ttc",
    ];

    for path in candidate_paths {
        if let Ok(bytes) = fs::read(path) {
            fonts
                .font_data
                .insert("cjk".to_owned(), egui::FontData::from_owned(bytes));
            fonts
                .families
                .entry(egui::FontFamily::Proportional)
                .or_default()
                .push("cjk".to_owned());
            fonts
                .families
                .entry(egui::FontFamily::Monospace)
                .or_default()
                .push("cjk".to_owned());
            break;
        }
    }

    ctx.set_fonts(fonts);
}

enum WorkerCommand {
    Connect { ip: String, port: u16 },
    Disconnect,
    RefreshPhotos,
    FetchThumb(u32),
    DownloadPhotos {
        photos: Vec<PhotoInfo>,
        dest_dir: PathBuf,
        skip_existing: bool,
    },
}

enum WorkerEvent {
    Status(String),
    Connected(DeviceInfo),
    Disconnected(Option<String>),
    PhotoListProgress { current: usize, total: usize },
    PhotoListLoaded(Vec<PhotoInfo>),
    ThumbLoaded {
        handle: u32,
        width: usize,
        height: usize,
        rgba: Vec<u8>,
    },
    ThumbError {
        handle: u32,
        error: String,
    },
    DownloadProgress {
        file_index: usize,
        total_files: usize,
        filename: String,
        bytes_done: u64,
        bytes_total: u64,
    },
    PhotoDownloaded(u32),
    DownloadFinished {
        downloaded: usize,
        skipped: usize,
        failed: usize,
        last_error: Option<String>,
    },
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum FilterMode {
    All,
    JpegOnly,
    RawOnly,
}

struct NikonWifiApp {
    cmd_tx: Sender<WorkerCommand>,
    ev_rx: Receiver<WorkerEvent>,

    ip: String,
    port: String,
    connected: bool,
    busy: bool,
    device_info: Option<DeviceInfo>,

    dest_dir: PathBuf,
    skip_existing: bool,
    filter_mode: FilterMode,

    photos: Vec<PhotoInfo>,
    selected_handles: HashSet<u32>,
    downloaded_handles: HashSet<u32>,

    active_handle: Option<u32>,
    thumb_texture: Option<(u32, egui::TextureHandle)>,
    thumb_status: String,

    status_text: String,
    progress_fraction: Option<f32>,
    progress_detail: String,
}

impl NikonWifiApp {
    fn new(ctx: egui::Context) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel::<WorkerCommand>();
        let (ev_tx, ev_rx) = mpsc::channel::<WorkerEvent>();

        thread::spawn(move || worker_loop(cmd_rx, ev_tx, ctx));

        let default_dir = dirs::picture_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("NikonD750");

        Self {
            cmd_tx,
            ev_rx,
            ip: "192.168.1.1".to_owned(),
            port: "15740".to_owned(),
            connected: false,
            busy: false,
            device_info: None,
            dest_dir: default_dir,
            skip_existing: true,
            filter_mode: FilterMode::All,
            photos: Vec::new(),
            selected_handles: HashSet::new(),
            downloaded_handles: HashSet::new(),
            active_handle: None,
            thumb_texture: None,
            thumb_status: String::new(),
            status_text: "尚未連線。請先將電腦 Wi-Fi 連上 Nikon D750 熱點，再點擊「連線相機」。".to_owned(),
            progress_fraction: None,
            progress_detail: String::new(),
        }
    }

    fn process_events(&mut self, ctx: &egui::Context) {
        while let Ok(ev) = self.ev_rx.try_recv() {
            match ev {
                WorkerEvent::Status(msg) => {
                    self.status_text = msg;
                }
                WorkerEvent::Connected(info) => {
                    self.connected = true;
                    self.busy = false;
                    self.status_text = format!("已連線至 {} {}，正在讀取照片清單...", info.manufacturer, info.model);
                    self.device_info = Some(info);
                    self.busy = true;
                    let _ = self.cmd_tx.send(WorkerCommand::RefreshPhotos);
                }
                WorkerEvent::Disconnected(err) => {
                    self.connected = false;
                    self.busy = false;
                    self.device_info = None;
                    self.photos.clear();
                    self.selected_handles.clear();
                    self.active_handle = None;
                    self.thumb_texture = None;
                    self.progress_fraction = None;
                    self.progress_detail.clear();
                    if let Some(e) = err {
                        self.status_text = format!("連線中斷 / 失敗: {}", e);
                    } else {
                        self.status_text = "已中斷相機連線。".to_owned();
                    }
                }
                WorkerEvent::PhotoListProgress { current, total } => {
                    if total > 0 {
                        self.progress_fraction = Some(current as f32 / total as f32);
                        self.progress_detail = format!("讀取照片資訊中... ({}/{})", current, total);
                    }
                }
                WorkerEvent::PhotoListLoaded(list) => {
                    self.busy = false;
                    self.progress_fraction = None;
                    self.progress_detail.clear();
                    self.status_text = format!("讀取完成，共找到 {} 個檔案。", list.len());
                    self.photos = list;
                }
                WorkerEvent::ThumbLoaded {
                    handle,
                    width,
                    height,
                    rgba,
                } => {
                    let color_image = egui::ColorImage::from_rgba_unmultiplied([width, height], &rgba);
                    let tex = ctx.load_texture(
                        format!("thumb_{}", handle),
                        color_image,
                        egui::TextureOptions::LINEAR,
                    );
                    self.thumb_texture = Some((handle, tex));
                    self.thumb_status.clear();
                }
                WorkerEvent::ThumbError { handle, error } => {
                    if self.active_handle == Some(handle) {
                        self.thumb_status = format!("無法載入縮圖: {}", error);
                    }
                }
                WorkerEvent::DownloadProgress {
                    file_index,
                    total_files,
                    filename,
                    bytes_done,
                    bytes_total,
                } => {
                    let file_frac = if bytes_total > 0 {
                        (bytes_done as f32 / bytes_total as f32).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    let overall = ((file_index as f32) + file_frac) / (total_files.max(1) as f32);
                    self.progress_fraction = Some(overall);
                    self.progress_detail = format!(
                        "下載中 ({}/{}) {} - {:.1} / {:.1} MB",
                        file_index + 1,
                        total_files,
                        filename,
                        bytes_done as f64 / (1024.0 * 1024.0),
                        bytes_total as f64 / (1024.0 * 1024.0),
                    );
                }
                WorkerEvent::PhotoDownloaded(handle) => {
                    self.downloaded_handles.insert(handle);
                    self.selected_handles.remove(&handle);
                }
                WorkerEvent::DownloadFinished {
                    downloaded,
                    skipped,
                    failed,
                    last_error,
                } => {
                    self.busy = false;
                    self.progress_fraction = None;
                    self.progress_detail.clear();
                    if let Some(err) = last_error {
                        self.status_text = format!(
                            "傳輸結束：成功 {} 張，略過 {} 張，失敗 {} 張（原因：{}）",
                            downloaded, skipped, failed, err
                        );
                    } else {
                        self.status_text = format!(
                            "傳輸完成！成功下載 {} 張，略過已存在 {} 張。",
                            downloaded, skipped
                        );
                    }
                }
            }
        }
    }

    fn filtered_photos(&self) -> Vec<&PhotoInfo> {
        self.photos
            .iter()
            .filter(|p| match self.filter_mode {
                FilterMode::All => true,
                FilterMode::JpegOnly => p.format_label() == "JPEG",
                FilterMode::RawOnly => p.format_label() == "NEF (RAW)",
            })
            .collect()
    }
}

impl eframe::App for NikonWifiApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.process_events(ctx);

        // Top Connection Bar
        egui::TopBottomPanel::top("top_bar").show(ctx, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.heading("📷 Nikon D750 Wi-Fi 傳輸");
                ui.separator();

                ui.label("相機 IP:");
                ui.add_enabled(
                    !self.connected && !self.busy,
                    egui::TextEdit::singleline(&mut self.ip).desired_width(110.0),
                );

                ui.label("Port:");
                ui.add_enabled(
                    !self.connected && !self.busy,
                    egui::TextEdit::singleline(&mut self.port).desired_width(55.0),
                );

                if !self.connected {
                    if ui
                        .add_enabled(!self.busy, egui::Button::new("🔗 連線相機"))
                        .clicked()
                    {
                        let port_num = self.port.trim().parse::<u16>().unwrap_or(15740);
                        self.busy = true;
                        self.status_text = format!("正在連線至 {}:{}...", self.ip.trim(), port_num);
                        let _ = self.cmd_tx.send(WorkerCommand::Connect {
                            ip: self.ip.trim().to_owned(),
                            port: port_num,
                        });
                    }
                } else {
                    if ui
                        .add_enabled(!self.busy, egui::Button::new("🔄 重新整理"))
                        .clicked()
                    {
                        self.busy = true;
                        self.status_text = "正在重新整理照片清單...".to_owned();
                        let _ = self.cmd_tx.send(WorkerCommand::RefreshPhotos);
                    }
                    if ui
                        .add_enabled(!self.busy, egui::Button::new("🔌 中斷連線"))
                        .clicked()
                    {
                        let _ = self.cmd_tx.send(WorkerCommand::Disconnect);
                    }
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if let Some(info) = &self.device_info {
                        ui.colored_label(
                            egui::Color32::from_rgb(46, 160, 67),
                            format!("● 已連線: {} {}", info.manufacturer, info.model),
                        );
                    } else {
                        ui.colored_label(egui::Color32::GRAY, "○ 未連線");
                    }
                });
            });

            ui.add_space(4.0);
            ui.separator();
            ui.add_space(4.0);

            // Second bar: Destination & actions
            ui.horizontal(|ui| {
                ui.label("儲存資料夾:");
                let mut dir_str = self.dest_dir.display().to_string();
                ui.add_enabled(false, egui::TextEdit::singleline(&mut dir_str).desired_width(280.0));
                if ui.button("📁 選擇資料夾").clicked() {
                    if let Some(folder) = rfd::FileDialog::new().pick_folder() {
                        self.dest_dir = folder;
                    }
                }
                if ui.button("📂 開啟資料夾").clicked() {
                    let _ = fs::create_dir_all(&self.dest_dir);
                    let _ = std::process::Command::new("explorer")
                        .arg(&self.dest_dir)
                        .spawn();
                }

                ui.checkbox(&mut self.skip_existing, "略過已存在檔案");
            });

            ui.add_space(4.0);

            // Filter & Selection bar
            ui.horizontal(|ui| {
                ui.label("篩選:");
                ui.selectable_value(&mut self.filter_mode, FilterMode::All, "全部");
                ui.selectable_value(&mut self.filter_mode, FilterMode::JpegOnly, "僅 JPEG");
                ui.selectable_value(&mut self.filter_mode, FilterMode::RawOnly, "僅 NEF (RAW)");

                ui.separator();

                if ui.add_enabled(self.connected && !self.busy, egui::Button::new("全選")).clicked() {
                    let handles: Vec<u32> = self.filtered_photos().iter().map(|p| p.handle).collect();
                    for h in handles {
                        self.selected_handles.insert(h);
                    }
                }
                if ui.add_enabled(self.connected && !self.busy, egui::Button::new("取消全選")).clicked() {
                    self.selected_handles.clear();
                }

                let selected_count = self.selected_handles.len();
                let dl_btn = egui::Button::new(format!("⬇ 下載選取照片 ({})", selected_count));
                if ui
                    .add_enabled(self.connected && !self.busy && selected_count > 0, dl_btn)
                    .clicked()
                {
                    let to_download: Vec<PhotoInfo> = self
                        .photos
                        .iter()
                        .filter(|p| self.selected_handles.contains(&p.handle))
                        .cloned()
                        .collect();
                    self.busy = true;
                    self.status_text = format!("開始下載 {} 個檔案...", to_download.len());
                    let _ = self.cmd_tx.send(WorkerCommand::DownloadPhotos {
                        photos: to_download,
                        dest_dir: self.dest_dir.clone(),
                        skip_existing: self.skip_existing,
                    });
                }
            });
            ui.add_space(6.0);
        });

        // Bottom Status & Progress Bar
        egui::TopBottomPanel::bottom("bottom_bar").show(ctx, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(&self.status_text);
            });
            if let Some(frac) = self.progress_fraction {
                ui.add(
                    egui::ProgressBar::new(frac)
                        .text(&self.progress_detail)
                        .animate(true),
                );
            }
            ui.add_space(4.0);
        });

        // Right Panel: Thumbnail Preview & Guide
        egui::SidePanel::right("preview_panel")
            .resizable(true)
            .default_width(300.0)
            .min_width(240.0)
            .show(ctx, |ui| {
                ui.add_space(6.0);
                if !self.connected {
                    ui.heading("📖 使用步驟");
                    ui.separator();
                    ui.label("1. 開啟 Nikon D750 相機電源。");
                    ui.add_space(4.0);
                    ui.label("2. 進入相機「設定選單」→「Wi-Fi」→「網路連線」設為「啟用」。");
                    ui.add_space(4.0);
                    ui.label("3. 在電腦右下角 Wi-Fi 清單中，連線至相機建立的熱點（通常名稱為 Nikon_WU2_...）。");
                    ui.add_space(4.0);
                    ui.label("4. 確認電腦已連上相機 Wi-Fi 後，點擊上方「🔗 連線相機」按鈕即可。");
                    ui.add_space(12.0);
                    ui.small("提示：Nikon D750 內建 Wi-Fi 預設 IP 為 192.168.1.1，連接埠為 15740 (PTP/IP)。");
                } else {
                    ui.heading("🖼 照片預覽");
                    ui.separator();
                    if let Some(active_h) = self.active_handle {
                        if let Some(photo) = self.photos.iter().find(|p| p.handle == active_h) {
                            if let Some((tex_h, tex)) = &self.thumb_texture {
                                if *tex_h == active_h {
                                    let avail = ui.available_width();
                                    let size = tex.size_vec2();
                                    let scale = (avail / size.x).min(240.0 / size.y).min(1.0);
                                    ui.image((tex.id(), size * scale));
                                } else {
                                    ui.label("正在載入縮圖...");
                                }
                            } else if !self.thumb_status.is_empty() {
                                ui.colored_label(egui::Color32::YELLOW, &self.thumb_status);
                            } else {
                                ui.label("正在載入縮圖...");
                            }

                            ui.add_space(8.0);
                            ui.label(format!("檔名：{}", photo.filename));
                            ui.label(format!("格式：{}", photo.format_label()));
                            ui.label(format!("大小：{}", photo.formatted_size()));
                            if photo.width > 0 && photo.height > 0 {
                                ui.label(format!("解析度：{} x {}", photo.width, photo.height));
                            }
                            if !photo.capture_date.is_empty() {
                                ui.label(format!("拍攝時間：{}", photo.formatted_date()));
                            }
                        }
                    } else {
                        ui.label("點擊左側清單中的照片即可預覽縮圖。");
                    }
                }
            });

        // Central Panel: Photo List
        egui::CentralPanel::default().show(ctx, |ui| {
            if !self.connected {
                ui.centered_and_justified(|ui| {
                    ui.label("請先連線至 Nikon D750 Wi-Fi 並點擊「連線相機」");
                });
                return;
            }

            let filtered: Vec<PhotoInfo> = self.filtered_photos().into_iter().cloned().collect();
            if filtered.is_empty() {
                ui.centered_and_justified(|ui| {
                    ui.label(if self.busy {
                        "正在讀取相機記憶卡內容..."
                    } else {
                        "找不到符合條件的照片。"
                    });
                });
                return;
            }

            egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| {
                egui::Grid::new("photo_grid")
                    .num_columns(6)
                    .striped(true)
                    .spacing([12.0, 6.0])
                    .show(ui, |ui| {
                        ui.strong("選取");
                        ui.strong("檔名");
                        ui.strong("格式");
                        ui.strong("大小");
                        ui.strong("拍攝時間");
                        ui.strong("狀態");
                        ui.end_row();

                        for photo in &filtered {
                            let mut checked = self.selected_handles.contains(&photo.handle);
                            if ui.checkbox(&mut checked, "").changed() {
                                if checked {
                                    self.selected_handles.insert(photo.handle);
                                } else {
                                    self.selected_handles.remove(&photo.handle);
                                }
                            }

                            let is_active = self.active_handle == Some(photo.handle);
                            if ui.selectable_label(is_active, &photo.filename).clicked() {
                                self.active_handle = Some(photo.handle);
                                self.thumb_status.clear();
                                if !self.busy {
                                    let _ = self.cmd_tx.send(WorkerCommand::FetchThumb(photo.handle));
                                }
                            }

                            ui.label(photo.format_label());
                            ui.label(photo.formatted_size());
                            ui.label(photo.formatted_date());

                            if self.downloaded_handles.contains(&photo.handle) {
                                ui.colored_label(egui::Color32::from_rgb(46, 160, 67), "✓ 已下載");
                            } else if self.dest_dir.join(&photo.filename).exists() {
                                ui.colored_label(egui::Color32::GRAY, "本機已存在");
                            } else {
                                ui.label("-");
                            }

                            ui.end_row();
                        }
                    });
            });
        });
    }
}

fn worker_loop(cmd_rx: Receiver<WorkerCommand>, ev_tx: Sender<WorkerEvent>, ctx: egui::Context) {
    let mut client: Option<PtpIpClient> = None;

    let send = |ev: WorkerEvent| {
        let _ = ev_tx.send(ev);
        ctx.request_repaint();
    };

    while let Ok(cmd) = cmd_rx.recv() {
        match cmd {
            WorkerCommand::Connect { ip, port } => {
                client = None;
                match PtpIpClient::connect(&ip, port, "NikonD750-PC") {
                    Ok(mut c) => match c.get_device_info() {
                        Ok(info) => {
                            client = Some(c);
                            send(WorkerEvent::Connected(info));
                        }
                        Err(e) => {
                            send(WorkerEvent::Disconnected(Some(format!(
                                "已連上但讀取相機資訊失敗: {}",
                                e
                            ))));
                        }
                    },
                    Err(e) => {
                        send(WorkerEvent::Disconnected(Some(format!(
                            "無法連線至 {}:{} ({})",
                            ip, port, e
                        ))));
                    }
                }
            }
            WorkerCommand::Disconnect => {
                client = None;
                send(WorkerEvent::Disconnected(None));
            }
            WorkerCommand::RefreshPhotos => {
                let Some(c) = client.as_mut() else {
                    send(WorkerEvent::Disconnected(Some("尚未連線".to_owned())));
                    continue;
                };

                let storages = match c.get_storage_ids() {
                    Ok(s) if !s.is_empty() => s,
                    Ok(_) => vec![0xFFFF_FFFF],
                    Err(_) => vec![0xFFFF_FFFF],
                };

                let mut all_handles = Vec::new();
                for sid in storages {
                    if let Ok(handles) = c.get_object_handles(sid) {
                        all_handles.extend(handles);
                    }
                }

                let total = all_handles.len();
                let mut photos = Vec::new();

                for (idx, handle) in all_handles.into_iter().enumerate() {
                    if idx % 10 == 0 || idx + 1 == total {
                        send(WorkerEvent::PhotoListProgress {
                            current: idx + 1,
                            total,
                        });
                    }
                    if let Ok(info) = c.get_object_info(handle) {
                        if info.is_image() && !info.filename.is_empty() {
                            photos.push(info);
                        }
                    }
                }

                // Sort newest first (by capture_date descending, then filename descending)
                photos.sort_by(|a, b| {
                    b.capture_date
                        .cmp(&a.capture_date)
                        .then_with(|| b.filename.cmp(&a.filename))
                });

                send(WorkerEvent::PhotoListLoaded(photos));
            }
            WorkerCommand::FetchThumb(handle) => {
                let Some(c) = client.as_mut() else { continue };
                match c.get_thumb(handle) {
                    Ok(bytes) => match image::load_from_memory(&bytes) {
                        Ok(img) => {
                            let rgba = img.to_rgba8();
                            let (w, h) = rgba.dimensions();
                            send(WorkerEvent::ThumbLoaded {
                                handle,
                                width: w as usize,
                                height: h as usize,
                                rgba: rgba.into_raw(),
                            });
                        }
                        Err(e) => {
                            send(WorkerEvent::ThumbError {
                                handle,
                                error: format!("縮圖解碼失敗: {}", e),
                            });
                        }
                    },
                    Err(e) => {
                        send(WorkerEvent::ThumbError {
                            handle,
                            error: e.to_string(),
                        });
                    }
                }
            }
            WorkerCommand::DownloadPhotos {
                photos,
                dest_dir,
                skip_existing,
            } => {
                let Some(c) = client.as_mut() else {
                    send(WorkerEvent::Disconnected(Some("尚未連線".to_owned())));
                    continue;
                };

                if let Err(e) = fs::create_dir_all(&dest_dir) {
                    send(WorkerEvent::Status(format!("無法建立資料夾: {}", e)));
                    send(WorkerEvent::DownloadFinished {
                        downloaded: 0,
                        skipped: 0,
                        failed: photos.len(),
                        last_error: Some(format!("無法建立資料夾: {}", e)),
                    });
                    continue;
                }

                let total_files = photos.len();
                let mut downloaded = 0usize;
                let mut skipped = 0usize;
                let mut failed = 0usize;
                let mut last_error: Option<String> = None;
                let mut conn_broken = false;

                for (idx, photo) in photos.iter().enumerate() {
                    let out_path = sanitize_filename(&dest_dir, &photo.filename);
                    if skip_existing && out_path.exists() {
                        skipped += 1;
                        send(WorkerEvent::PhotoDownloaded(photo.handle));
                        continue;
                    }

                    let tmp_path = out_path.with_extension("part");
                    let file = match File::create(&tmp_path) {
                        Ok(f) => f,
                        Err(e) => {
                            failed += 1;
                            last_error = Some(format!("建立檔案失敗 ({}): {}", photo.filename, e));
                            continue;
                        }
                    };
                    let mut writer = BufWriter::new(file);

                    let filename = photo.filename.clone();
                    let res = c.download_object(photo.handle, photo.size, &mut writer, |done, total| {
                        send(WorkerEvent::DownloadProgress {
                            file_index: idx,
                            total_files,
                            filename: filename.clone(),
                            bytes_done: done,
                            bytes_total: total,
                        });
                    });

                    drop(writer);

                    match res {
                        Ok(()) => {
                            if let Err(e) = fs::rename(&tmp_path, &out_path) {
                                let _ = fs::remove_file(&tmp_path);
                                failed += 1;
                                last_error = Some(format!("儲存檔案失敗 ({}): {}", photo.filename, e));
                            } else {
                                downloaded += 1;
                                send(WorkerEvent::PhotoDownloaded(photo.handle));
                            }
                        }
                        Err(e) => {
                            let _ = fs::remove_file(&tmp_path);
                            let kind = e.kind();
                            failed += 1;
                            last_error = Some(format!("{} 下載失敗: {}", photo.filename, e));
                            if matches!(
                                kind,
                                std::io::ErrorKind::ConnectionReset
                                    | std::io::ErrorKind::ConnectionAborted
                                    | std::io::ErrorKind::BrokenPipe
                                    | std::io::ErrorKind::UnexpectedEof
                            ) {
                                failed += total_files.saturating_sub(idx + 1);
                                conn_broken = true;
                                break;
                            }
                        }
                    }
                }

                send(WorkerEvent::DownloadFinished {
                    downloaded,
                    skipped,
                    failed,
                    last_error: last_error.clone(),
                });

                if conn_broken {
                    client = None;
                    send(WorkerEvent::Disconnected(last_error));
                }
            }
        }
    }
}

fn sanitize_filename(dest_dir: &Path, filename: &str) -> PathBuf {
    let clean: String = filename
        .chars()
        .map(|c| match c {
            '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            _ => c,
        })
        .collect();
    dest_dir.join(clean)
}
