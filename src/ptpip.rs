use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

// PTP/IP Packet Types
const PKT_INIT_COMMAND_REQUEST: u32 = 0x0000_0001;
const PKT_INIT_COMMAND_ACK: u32 = 0x0000_0002;
const PKT_INIT_EVENT_REQUEST: u32 = 0x0000_0003;
const PKT_INIT_EVENT_ACK: u32 = 0x0000_0004;
const PKT_INIT_FAIL: u32 = 0x0000_0005;
const PKT_CMD_REQUEST: u32 = 0x0000_0006;
const PKT_CMD_RESPONSE: u32 = 0x0000_0007;
const PKT_START_DATA: u32 = 0x0000_0009;
const PKT_DATA: u32 = 0x0000_000A;
const PKT_CANCEL: u32 = 0x0000_000B;
const PKT_END_DATA: u32 = 0x0000_000C;
const PKT_PROBE_REQUEST: u32 = 0x0000_000D;
const PKT_PROBE_RESPONSE: u32 = 0x0000_000E;

// PTP Operation Codes
const OP_GET_DEVICE_INFO: u16 = 0x1001;
const OP_OPEN_SESSION: u16 = 0x1002;
const OP_CLOSE_SESSION: u16 = 0x1003;
const OP_GET_STORAGE_IDS: u16 = 0x1004;
const OP_GET_OBJECT_HANDLES: u16 = 0x1007;
const OP_GET_OBJECT_INFO: u16 = 0x1008;
const OP_GET_OBJECT: u16 = 0x1009;
const OP_GET_THUMB: u16 = 0x100A;
const OP_GET_PARTIAL_OBJECT: u16 = 0x101B;

// PTP Response Codes
const RESP_OK: u16 = 0x2001;
const RESP_OPERATION_NOT_SUPPORTED: u16 = 0x2005;
const RESP_SESSION_ALREADY_OPEN: u16 = 0x201E;

// PTP Object Formats
pub const FMT_ASSOCIATION: u16 = 0x3001;
pub const FMT_JPEG: u16 = 0x3801;
pub const FMT_UNDEFINED: u16 = 0x3000; // Nikon NEF RAW often uses 0x3000

#[derive(Debug, Clone)]
pub struct DeviceInfo {
    pub manufacturer: String,
    pub model: String,
    pub serial_number: String,
    pub responder_name: String,
}

#[derive(Debug, Clone)]
pub struct PhotoInfo {
    pub handle: u32,
    pub storage_id: u32,
    pub format: u16,
    pub size: u32,
    pub width: u32,
    pub height: u32,
    pub filename: String,
    pub capture_date: String,
}

impl PhotoInfo {
    pub fn format_label(&self) -> &'static str {
        let upper = self.filename.to_ascii_uppercase();
        if upper.ends_with(".NEF") {
            "NEF (RAW)"
        } else if upper.ends_with(".JPG") || upper.ends_with(".JPEG") || self.format == FMT_JPEG {
            "JPEG"
        } else if upper.ends_with(".MOV") || upper.ends_with(".MP4") {
            "VIDEO"
        } else if self.format == FMT_UNDEFINED {
            "RAW/OTHER"
        } else {
            "FILE"
        }
    }

    pub fn is_image(&self) -> bool {
        self.format != FMT_ASSOCIATION
    }

    pub fn formatted_size(&self) -> String {
        let mb = self.size as f64 / (1024.0 * 1024.0);
        if mb >= 1.0 {
            format!("{:.2} MB", mb)
        } else {
            format!("{:.0} KB", self.size as f64 / 1024.0)
        }
    }

    pub fn formatted_date(&self) -> String {
        // PTP date format is typically YYYYMMDDTHHMMSS
        if self.capture_date.len() >= 15 && self.capture_date.as_bytes()[8] == b'T' {
            format!(
                "{}-{}-{} {}:{}:{}",
                &self.capture_date[0..4],
                &self.capture_date[4..6],
                &self.capture_date[6..8],
                &self.capture_date[9..11],
                &self.capture_date[11..13],
                &self.capture_date[13..15],
            )
        } else {
            self.capture_date.clone()
        }
    }
}

pub struct PtpIpClient {
    cmd_stream: TcpStream,
    _event_stream: TcpStream,
    stop_flag: Arc<AtomicBool>,
    transaction_id: u32,
    pub responder_name: String,
    pub conn_number: u32,
}

impl PtpIpClient {
    pub fn connect(ip: &str, port: u16, client_name: &str) -> io::Result<Self> {
        let addr: SocketAddr = format!("{}:{}", ip, port)
            .parse()
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, format!("無效的 IP 位址: {}", e)))?;

        // 1. Connect Command Channel
        let mut cmd_stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5))
            .map_err(|e| io::Error::new(e.kind(), format!("[階段1: Command連線] {}", e)))?;
        cmd_stream.set_read_timeout(Some(Duration::from_secs(8)))?;
        cmd_stream.set_write_timeout(Some(Duration::from_secs(8)))?;
        let _ = cmd_stream.set_nodelay(true);

        // Send Init_Command_Request
        let guid: [u8; 16] = [
            0x4E, 0x49, 0x4B, 0x4F, 0x4E, 0x44, 0x37, 0x35,
            0x30, 0x57, 0x49, 0x46, 0x49, 0x00, 0x01, 0x01,
        ];
        let mut payload = Vec::new();
        payload.extend_from_slice(&guid);
        for u in client_name.encode_utf16() {
            payload.extend_from_slice(&u.to_le_bytes());
        }
        payload.extend_from_slice(&0u16.to_le_bytes()); // null terminator
        payload.extend_from_slice(&0x0001_0000u32.to_le_bytes()); // protocol version 1.0

        write_packet(&mut cmd_stream, PKT_INIT_COMMAND_REQUEST, &payload)
            .map_err(|e| io::Error::new(e.kind(), format!("[階段2: 傳送Init_Command] {}", e)))?;

        // Read Init_Command_Ack
        let (pkt_type, ack_data) = read_packet(&mut cmd_stream)
            .map_err(|e| io::Error::new(e.kind(), format!("[階段2: 讀取Init_Command_Ack] {}", e)))?;
        if pkt_type == PKT_INIT_FAIL {
            let reason = if ack_data.len() >= 4 {
                u32::from_le_bytes(ack_data[0..4].try_into().unwrap())
            } else {
                0
            };
            return Err(io::Error::new(
                io::ErrorKind::ConnectionRefused,
                format!("[階段2] 相機拒絕連線 (Init_Fail 錯誤碼: 0x{:08X})", reason),
            ));
        }
        if pkt_type != PKT_INIT_COMMAND_ACK || ack_data.len() < 20 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("[階段2] 非預期的 Init_Command 回應封包類型: 0x{:08X}", pkt_type),
            ));
        }

        let conn_number = u32::from_le_bytes(ack_data[0..4].try_into().unwrap());
        let responder_name = parse_utf16_z(&ack_data[20..]);

        // Brief pause for Nikon Wi-Fi module before opening Event channel
        std::thread::sleep(Duration::from_millis(100));

        // 2. Connect Event Channel
        let mut event_stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5))
            .map_err(|e| io::Error::new(e.kind(), format!("[階段3: Event連線] {}", e)))?;
        event_stream.set_read_timeout(Some(Duration::from_secs(8)))?;
        event_stream.set_write_timeout(Some(Duration::from_secs(8)))?;
        let _ = event_stream.set_nodelay(true);

        write_packet(&mut event_stream, PKT_INIT_EVENT_REQUEST, &conn_number.to_le_bytes())
            .map_err(|e| io::Error::new(e.kind(), format!("[階段4: 傳送Init_Event] {}", e)))?;
        let (ev_type, _) = read_packet(&mut event_stream)
            .map_err(|e| io::Error::new(e.kind(), format!("[階段4: 讀取Init_Event_Ack] {}", e)))?;
        if ev_type != PKT_INIT_EVENT_ACK {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("[階段4] Event 通道交握失敗 (封包類型: 0x{:08X})", ev_type),
            ));
        }

        let stop_flag = Arc::new(AtomicBool::new(false));

        // Spawn background Event reader + Keep-Alive thread (every 5s send Probe_Request 0x0D)
        if let Ok(mut ev_clone) = event_stream.try_clone() {
            let stop_bg = Arc::clone(&stop_flag);
            let _ = ev_clone.set_read_timeout(Some(Duration::from_secs(5)));
            std::thread::spawn(move || {
                while !stop_bg.load(Ordering::Relaxed) {
                    match read_packet(&mut ev_clone) {
                        Ok((PKT_PROBE_REQUEST, _)) => {
                            let _ = write_packet(&mut ev_clone, PKT_PROBE_RESPONSE, &[]);
                        }
                        Ok(_) => {}
                        Err(e)
                            if e.kind() == io::ErrorKind::TimedOut
                                || e.kind() == io::ErrorKind::WouldBlock =>
                        {
                            // Proactive keep-alive probe every 5s
                            if write_packet(&mut ev_clone, PKT_PROBE_REQUEST, &[]).is_err() {
                                break;
                            }
                        }
                        Err(_) => break,
                    }
                }
            });
        }

        // Pause briefly so Murata LBWA1U5YR1 module finishes notifying D750 main CPU
        std::thread::sleep(Duration::from_millis(300));

        let mut client = Self {
            cmd_stream,
            _event_stream: event_stream,
            stop_flag,
            transaction_id: 0,
            responder_name,
            conn_number,
        };

        // 3. Open PTP Session (TransactionID = 0 per PTP spec)
        if let Err(e) = client.open_session_with_dataphase(1, 1) {
            // Fallback: try DataPhaseInfo = 0 (some firmware expects 0 for No-Data ops)
            if let Err(e2) = client.open_session_with_dataphase(1, 0) {
                return Err(io::Error::new(
                    e.kind(),
                    format!(
                        "[階段5: OpenSession | 相機='{}' conn={}] dp=1失敗: {} | dp=0亦失敗: {}",
                        client.responder_name, client.conn_number, e, e2
                    ),
                ));
            }
        }

        // Restore normal read timeout after handshake
        let _ = client.cmd_stream.set_read_timeout(Some(Duration::from_secs(15)));

        Ok(client)
    }

    fn next_tx_id(&mut self) -> u32 {
        let id = self.transaction_id;
        self.transaction_id = self.transaction_id.wrapping_add(1);
        id
    }

    fn send_cmd_with_dataphase(&mut self, op_code: u16, params: &[u32], data_phase: u32) -> io::Result<u32> {
        let tx_id = self.next_tx_id();
        let mut payload = Vec::with_capacity(10 + params.len() * 4);
        payload.extend_from_slice(&data_phase.to_le_bytes());
        payload.extend_from_slice(&op_code.to_le_bytes());
        payload.extend_from_slice(&tx_id.to_le_bytes());
        for &p in params {
            payload.extend_from_slice(&p.to_le_bytes());
        }
        write_packet(&mut self.cmd_stream, PKT_CMD_REQUEST, &payload)?;
        Ok(tx_id)
    }

    fn send_cmd(&mut self, op_code: u16, params: &[u32]) -> io::Result<u32> {
        self.send_cmd_with_dataphase(op_code, params, 1)
    }

    fn exec_no_data_with_dataphase(&mut self, op_code: u16, params: &[u32], data_phase: u32) -> io::Result<u16> {
        let _tx_id = self.send_cmd_with_dataphase(op_code, params, data_phase)?;
        loop {
            let (pkt_type, data) = read_packet(&mut self.cmd_stream)?;
            match pkt_type {
                PKT_CMD_RESPONSE if data.len() >= 2 => {
                    return Ok(u16::from_le_bytes(data[0..2].try_into().unwrap()));
                }
                PKT_PROBE_REQUEST => {
                    let _ = write_packet(&mut self.cmd_stream, PKT_PROBE_RESPONSE, &[]);
                }
                PKT_CANCEL => {
                    return Err(io::Error::new(io::ErrorKind::Interrupted, "相機取消了操作"));
                }
                other => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("收到非預期封包類型 0x{:08X} (長度 {})", other, data.len()),
                    ));
                }
            }
        }
    }

    fn exec_no_data(&mut self, op_code: u16, params: &[u32]) -> io::Result<u16> {
        self.exec_no_data_with_dataphase(op_code, params, 1)
    }

    fn exec_data_in(&mut self, op_code: u16, params: &[u32]) -> io::Result<(u16, Vec<u8>)> {
        let mut buf = Vec::new();
        let resp = self.exec_data_in_stream(op_code, params, &mut buf, |_, _| {})?;
        Ok((resp, buf))
    }

    fn exec_data_in_stream<W, F>(
        &mut self,
        op_code: u16,
        params: &[u32],
        writer: &mut W,
        mut on_progress: F,
    ) -> io::Result<u16>
    where
        W: Write,
        F: FnMut(u64, u64),
    {
        let _tx_id = self.send_cmd(op_code, params)?;
        let mut total_size: u64 = 0;
        let mut received: u64 = 0;

        loop {
            let (pkt_type, data) = read_packet(&mut self.cmd_stream)?;
            match pkt_type {
                PKT_START_DATA => {
                    if data.len() >= 12 {
                        total_size = u64::from_le_bytes(data[4..12].try_into().unwrap());
                        on_progress(0, total_size);
                    }
                }
                PKT_DATA | PKT_END_DATA => {
                    if data.len() > 4 {
                        let chunk = &data[4..];
                        writer.write_all(chunk)?;
                        received += chunk.len() as u64;
                        on_progress(received, total_size.max(received));
                    }
                }
                PKT_CMD_RESPONSE => {
                    if data.len() >= 2 {
                        let resp_code = u16::from_le_bytes(data[0..2].try_into().unwrap());
                        return Ok(resp_code);
                    }
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "回應封包長度不足"));
                }
                PKT_PROBE_REQUEST => {
                    let _ = write_packet(&mut self.cmd_stream, PKT_PROBE_RESPONSE, &[]);
                }
                PKT_CANCEL => {
                    return Err(io::Error::new(io::ErrorKind::Interrupted, "傳輸已被相機取消"));
                }
                _ => {}
            }
        }
    }

    pub fn open_session_with_dataphase(&mut self, session_id: u32, data_phase: u32) -> io::Result<()> {
        let code = self.exec_no_data_with_dataphase(OP_OPEN_SESSION, &[session_id], data_phase)?;
        if code == RESP_OK || code == RESP_SESSION_ALREADY_OPEN {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::Other,
                format!("OpenSession 失敗 (錯誤碼: 0x{:04X})", code),
            ))
        }
    }

    pub fn close_session(&mut self) {
        let _ = self.exec_no_data(OP_CLOSE_SESSION, &[]);
    }

    pub fn get_device_info(&mut self) -> io::Result<DeviceInfo> {
        let (code, data) = self.exec_data_in(OP_GET_DEVICE_INFO, &[])?;
        if code != RESP_OK {
            return Err(io::Error::new(
                io::ErrorKind::Other,
                format!("GetDeviceInfo 失敗 (0x{:04X})", code),
            ));
        }

        let mut cursor = ByteCursor::new(&data);
        let _std_ver = cursor.read_u16()?;
        let _vendor_ext_id = cursor.read_u32()?;
        let _vendor_ext_ver = cursor.read_u16()?;
        let _vendor_ext_desc = cursor.read_ptp_string()?;
        let _functional_mode = cursor.read_u16()?;
        cursor.skip_u16_array()?; // ops supported
        cursor.skip_u16_array()?; // events supported
        cursor.skip_u16_array()?; // device props supported
        cursor.skip_u16_array()?; // capture formats
        cursor.skip_u16_array()?; // image formats
        let manufacturer = cursor.read_ptp_string()?;
        let model = cursor.read_ptp_string()?;
        let _device_version = cursor.read_ptp_string()?;
        let serial_number = cursor.read_ptp_string()?;

        Ok(DeviceInfo {
            manufacturer,
            model,
            serial_number,
            responder_name: self.responder_name.clone(),
        })
    }

    pub fn get_storage_ids(&mut self) -> io::Result<Vec<u32>> {
        let (code, data) = self.exec_data_in(OP_GET_STORAGE_IDS, &[])?;
        if code != RESP_OK {
            return Err(io::Error::new(
                io::ErrorKind::Other,
                format!("GetStorageIDs 失敗 (0x{:04X})", code),
            ));
        }
        let mut cursor = ByteCursor::new(&data);
        cursor.read_u32_array()
    }

    pub fn get_object_handles(&mut self, storage_id: u32) -> io::Result<Vec<u32>> {
        let (code, data) = self.exec_data_in(OP_GET_OBJECT_HANDLES, &[storage_id, 0x0000_0000, 0x0000_0000])?;
        if code != RESP_OK {
            return Err(io::Error::new(
                io::ErrorKind::Other,
                format!("GetObjectHandles 失敗 (0x{:04X})", code),
            ));
        }
        let mut cursor = ByteCursor::new(&data);
        cursor.read_u32_array()
    }

    pub fn get_object_info(&mut self, handle: u32) -> io::Result<PhotoInfo> {
        let (code, data) = self.exec_data_in(OP_GET_OBJECT_INFO, &[handle])?;
        if code != RESP_OK {
            return Err(io::Error::new(
                io::ErrorKind::Other,
                format!("GetObjectInfo 失敗 (0x{:04X})", code),
            ));
        }
        let mut cursor = ByteCursor::new(&data);
        let storage_id = cursor.read_u32()?;
        let format = cursor.read_u16()?;
        let _protection = cursor.read_u16()?;
        let size = cursor.read_u32()?;
        let _thumb_format = cursor.read_u16()?;
        let _thumb_size = cursor.read_u32()?;
        let _thumb_w = cursor.read_u32()?;
        let _thumb_h = cursor.read_u32()?;
        let width = cursor.read_u32()?;
        let height = cursor.read_u32()?;
        let _bit_depth = cursor.read_u32()?;
        let _parent = cursor.read_u32()?;
        let _assoc_type = cursor.read_u16()?;
        let _assoc_desc = cursor.read_u32()?;
        let _seq_num = cursor.read_u32()?;
        let filename = cursor.read_ptp_string()?;
        let capture_date = cursor.read_ptp_string().unwrap_or_default();

        Ok(PhotoInfo {
            handle,
            storage_id,
            format,
            size,
            width,
            height,
            filename,
            capture_date,
        })
    }

    pub fn get_thumb(&mut self, handle: u32) -> io::Result<Vec<u8>> {
        let (code, data) = self.exec_data_in(OP_GET_THUMB, &[handle])?;
        if code != RESP_OK {
            return Err(io::Error::new(
                io::ErrorKind::Other,
                format!("GetThumb 失敗 (0x{:04X})", code),
            ));
        }
        Ok(data)
    }

    pub fn download_object<W, F>(
        &mut self,
        handle: u32,
        expected_size: u32,
        writer: &mut W,
        mut on_progress: F,
    ) -> io::Result<()>
    where
        W: Write,
        F: FnMut(u64, u64),
    {
        // Increase read timeout for Wi-Fi transfer stability
        let _ = self.cmd_stream.set_read_timeout(Some(Duration::from_secs(30)));

        // Prefer chunked GetPartialObject (0x101B) in 512 KB chunks to avoid overflowing D750 Wi-Fi buffer
        if expected_size > 0 {
            const CHUNK_SIZE: u32 = 512 * 1024;
            let total = expected_size as u64;
            let mut offset: u32 = 0;

            on_progress(0, total);

            while offset < expected_size {
                let req_len = (expected_size - offset).min(CHUNK_SIZE);
                let (code, data) = self.exec_data_in(OP_GET_PARTIAL_OBJECT, &[handle, offset, req_len])?;

                if code == RESP_OPERATION_NOT_SUPPORTED && offset == 0 {
                    // Fallback to full GetObject if camera doesn't support GetPartialObject
                    let res = self.exec_data_in_stream(OP_GET_OBJECT, &[handle], writer, &mut on_progress);
                    let _ = self.cmd_stream.set_read_timeout(Some(Duration::from_secs(15)));
                    let code2 = res?;
                    if code2 != RESP_OK {
                        return Err(io::Error::new(
                            io::ErrorKind::Other,
                            format!("GetObject 失敗 (0x{:04X})", code2),
                        ));
                    }
                    return Ok(());
                }

                if code != RESP_OK {
                    let _ = self.cmd_stream.set_read_timeout(Some(Duration::from_secs(15)));
                    return Err(io::Error::new(
                        io::ErrorKind::Other,
                        format!("GetPartialObject 失敗 (錯誤碼: 0x{:04X}, offset={})", code, offset),
                    ));
                }

                if data.is_empty() {
                    break;
                }

                writer.write_all(&data)?;
                offset = offset.saturating_add(data.len() as u32);
                on_progress(offset as u64, total);
            }

            let _ = self.cmd_stream.set_read_timeout(Some(Duration::from_secs(15)));
            return Ok(());
        }

        // Fallback when expected_size == 0
        let res = self.exec_data_in_stream(OP_GET_OBJECT, &[handle], writer, on_progress);
        let _ = self.cmd_stream.set_read_timeout(Some(Duration::from_secs(15)));

        let code = res?;
        if code != RESP_OK {
            return Err(io::Error::new(
                io::ErrorKind::Other,
                format!("GetObject 失敗 (0x{:04X})", code),
            ));
        }
        Ok(())
    }
}

impl Drop for PtpIpClient {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        self.close_session();
    }
}

fn write_packet(stream: &mut TcpStream, pkt_type: u32, payload: &[u8]) -> io::Result<()> {
    let total_len = (8 + payload.len()) as u32;
    let mut buf = Vec::with_capacity(total_len as usize);
    buf.extend_from_slice(&total_len.to_le_bytes());
    buf.extend_from_slice(&pkt_type.to_le_bytes());
    buf.extend_from_slice(payload);
    stream.write_all(&buf)?;
    stream.flush()
}

fn read_packet(stream: &mut TcpStream) -> io::Result<(u32, Vec<u8>)> {
    let mut header = [0u8; 8];
    stream.read_exact(&mut header)?;
    let total_len = u32::from_le_bytes(header[0..4].try_into().unwrap()) as usize;
    let pkt_type = u32::from_le_bytes(header[4..8].try_into().unwrap());
    if total_len < 8 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("無效的 PTP/IP 封包長度: {}", total_len),
        ));
    }
    let payload_len = total_len - 8;
    let mut payload = vec![0u8; payload_len];
    if payload_len > 0 {
        stream.read_exact(&mut payload)?;
    }
    Ok((pkt_type, payload))
}

fn parse_utf16_z(bytes: &[u8]) -> String {
    let mut u16s = Vec::new();
    for chunk in bytes.chunks_exact(2) {
        let val = u16::from_le_bytes([chunk[0], chunk[1]]);
        if val == 0 {
            break;
        }
        u16s.push(val);
    }
    String::from_utf16_lossy(&u16s)
}

struct ByteCursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> ByteCursor<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn read_u8(&mut self) -> io::Result<u8> {
        if self.pos >= self.data.len() {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "EOF"));
        }
        let v = self.data[self.pos];
        self.pos += 1;
        Ok(v)
    }

    fn read_u16(&mut self) -> io::Result<u16> {
        if self.pos + 2 > self.data.len() {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "EOF"));
        }
        let v = u16::from_le_bytes([self.data[self.pos], self.data[self.pos + 1]]);
        self.pos += 2;
        Ok(v)
    }

    fn read_u32(&mut self) -> io::Result<u32> {
        if self.pos + 4 > self.data.len() {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "EOF"));
        }
        let v = u32::from_le_bytes(self.data[self.pos..self.pos + 4].try_into().unwrap());
        self.pos += 4;
        Ok(v)
    }

    fn skip_u16_array(&mut self) -> io::Result<()> {
        let count = self.read_u32()? as usize;
        let bytes = count.saturating_mul(2);
        if self.pos + bytes > self.data.len() {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "EOF"));
        }
        self.pos += bytes;
        Ok(())
    }

    fn read_u32_array(&mut self) -> io::Result<Vec<u32>> {
        let count = self.read_u32()? as usize;
        let mut out = Vec::with_capacity(count.min(65536));
        for _ in 0..count {
            out.push(self.read_u32()?);
        }
        Ok(out)
    }

    fn read_ptp_string(&mut self) -> io::Result<String> {
        let num_chars = self.read_u8()? as usize;
        if num_chars == 0 {
            return Ok(String::new());
        }
        let mut u16s = Vec::with_capacity(num_chars);
        for _ in 0..num_chars {
            let c = self.read_u16()?;
            if c != 0 {
                u16s.push(c);
            }
        }
        Ok(String::from_utf16_lossy(&u16s))
    }
}
