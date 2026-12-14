# Nikon D750 Wi-Fi 照片傳輸工具

使用 **Rust + egui** 撰寫的輕量級 Windows 桌面程式，透過 **PTP/IP（ISO 15740）** 協定直接與 **Nikon D750** 內建 Wi-Fi（Murata `LBWA1U5YR1` 模組）連線，無需安裝任何驅動程式或額外執行環境，即可瀏覽、預覽與下載記憶卡中的照片。

## 功能特色
- 透過 Wi-Fi（PTP/IP，預設 `192.168.1.1:15740`）直接連線 Nikon D750
- 讀取記憶卡檔案清單（支援 **JPEG** 與 **NEF RAW**）與格式篩選
- 點擊照片即時載入縮圖預覽與拍攝資訊
- **512 KB 分段下載（`GetPartialObject`）**，穩定傳輸大型檔案並即時顯示進度
- 背景 **Keep-Alive（`Probe_Request`）** 保活機制，瀏覽照片時不易斷線
- 支援自訂儲存資料夾與自動略過已存在檔案
- 繁體中文介面（自動載入 Windows 系統中文字型），編譯為單一獨立 `.exe`

## 使用步驟
1. 開啟 Nikon D750，進入「設定選單 → Wi-Fi → 網路連線 → 啟用」。
2. 將電腦 Wi-Fi 連線至相機熱點（例如 `Nikon_WU2_...`）。
   > **提示**：為避免 Windows 等待無網際網路偵測或自動切回其他 Wi-Fi，可將該熱點設為手動 IP `192.168.1.2`、子網路遮罩 `255.255.255.0`，且**閘道與 DNS 留空**。
3. 執行 `nikon-d750-wifi.exe`，點擊「**連線相機**」即可讀取並下載照片。

## 從原始碼建置
需要安裝 Rust 工具鏈與 Visual Studio C++ Build Tools：

```bash
cargo build --release
```

編譯完成後的執行檔位於 `target/release/nikon-d750-wifi.exe`。
