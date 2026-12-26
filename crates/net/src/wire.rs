//! Each short-lived connection gets fresh Noise transport keys. The initiator
//! must send an authenticated Hello before we disclose anything about this PC.

use anyhow::{Result, ensure};
use serde::{Serialize, de::DeserializeOwned};
use snow::{Builder, TransportState};
use std::{
    fs::{self, File},
    io::{Read, Write},
    net::TcpStream,
    path::Path,
    time::Duration,
};
use tempfile::NamedTempFile;

use super::Runtime;

const CHUNK: usize = 60 * 1024;
const MAX_JSON: usize = 32 * 1024 * 1024;

pub(super) struct Channel<'a> {
    runtime: &'a Runtime,
    stream: TcpStream,
    cipher: TransportState,
    buffer: Vec<u8>,
    plain: Vec<u8>,
}

fn write_packet(stream: &mut TcpStream, packet: &[u8]) -> Result<()> {
    stream.write_all(&u16::try_from(packet.len())?.to_be_bytes())?;
    stream.write_all(packet)?;
    Ok(())
}

fn read_packet<'a>(stream: &mut TcpStream, buffer: &'a mut [u8]) -> Result<&'a [u8]> {
    let mut len = [0; 2];
    stream.read_exact(&mut len)?;
    let bytes = &mut buffer[..u16::from_be_bytes(len) as usize];
    stream.read_exact(bytes)?;
    Ok(bytes)
}

impl<'a> Channel<'a> {
    pub fn open(
        mut stream: TcpStream,
        runtime: &'a Runtime,
        client: bool,
        timeout: Duration,
    ) -> Result<Self> {
        runtime.check_active()?;
        stream.set_nonblocking(false)?;
        stream.set_nodelay(true)?;
        stream.set_read_timeout(Some(timeout))?;
        stream.set_write_timeout(Some(timeout))?;
        let builder = Builder::new("Noise_NNpsk0_25519_ChaChaPoly_BLAKE2s".parse()?)
            .prologue(b"peglane/1")?
            .psk(0, &runtime.key)?;
        let mut handshake = if client {
            builder.build_initiator()?
        } else {
            builder.build_responder()?
        };
        let mut buffer = vec![0; u16::MAX as usize];
        let mut plain = buffer.clone();
        for send in [client, !client] {
            if send {
                let len = handshake.write_message(&[], &mut buffer)?;
                write_packet(&mut stream, &buffer[..len])?;
            } else {
                let packet = read_packet(&mut stream, &mut buffer)?;
                ensure!(
                    handshake.read_message(packet, &mut plain)? == 0,
                    "unexpected handshake data"
                );
            }
        }
        Ok(Self {
            runtime,
            stream,
            cipher: handshake.into_transport_mode()?,
            buffer,
            plain,
        })
    }

    fn send(&mut self, data: &[u8]) -> Result<()> {
        self.runtime.check_active()?;
        let len = self.cipher.write_message(data, &mut self.buffer)?;
        write_packet(&mut self.stream, &self.buffer[..len])
    }

    fn receive(&mut self) -> Result<&[u8]> {
        self.runtime.check_active()?;
        let packet = read_packet(&mut self.stream, &mut self.buffer)?;
        self.runtime.check_active()?;
        let len = self.cipher.read_message(packet, &mut self.plain)?;
        Ok(&self.plain[..len])
    }

    pub fn write_json(&mut self, data: &impl Serialize) -> Result<()> {
        let bytes = serde_json::to_vec(data)?;
        ensure!(bytes.len() <= MAX_JSON, "message too large");
        for chunk in bytes.chunks(CHUNK) {
            self.send(chunk)?;
        }
        self.send(&[])
    }

    pub fn read_json<T: DeserializeOwned>(&mut self) -> Result<T> {
        let mut bytes = Vec::new();
        loop {
            let data = self.receive()?;
            if data.is_empty() {
                return Ok(serde_json::from_slice(&bytes)?);
            }
            ensure!(bytes.len() + data.len() <= MAX_JSON, "message too large");
            bytes.extend_from_slice(data);
        }
    }

    pub fn upload(&mut self, hash: &str, size: u64) -> Result<()> {
        let path = self.runtime.object_path(hash, size)?;
        ensure!(fs::symlink_metadata(&path)?.is_file(), "invalid attachment");
        let mut file = File::open(path)?.take(size);
        ensure!(
            file.get_ref().metadata()?.len() == size,
            "attachment size mismatch"
        );
        let mut chunk = vec![0; CHUNK];
        loop {
            let len = file.read(&mut chunk)?;
            self.send(&chunk[..len])?;
            if len == 0 {
                return Ok(());
            }
        }
    }

    pub fn download(&mut self, path: &Path, hash: &str, size: u64) -> Result<()> {
        let mut temp = NamedTempFile::new_in(&self.runtime.objects)?;
        let mut digest = blake3::Hasher::new();
        let mut remaining = size;
        loop {
            let data = self.receive()?;
            if data.is_empty() {
                break;
            }
            ensure!(data.len() as u64 <= remaining, "oversized attachment");
            temp.write_all(data)?;
            digest.update(data);
            remaining -= data.len() as u64;
        }
        ensure!(
            remaining == 0 && digest.finalize().to_hex().as_str() == hash,
            "attachment integrity failure"
        );
        temp.persist(path)?;
        Ok(())
    }
}
