use std::io::{self, Read};

pub(crate) const MAX_RPC_REQUEST_BYTES: usize = 2 * 1024 * 1024;
const INPUT_CHANNEL_CAPACITY: usize = 8;
const INPUT_CHUNK_BYTES: usize = 8 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum RpcReadError {
    TooLarge,
    InvalidUtf8,
    Io,
}

pub(crate) struct RpcRecordReader {
    receiver: tokio::sync::mpsc::Receiver<std::result::Result<Option<String>, RpcReadError>>,
    _worker: std::thread::JoinHandle<()>,
    finished: bool,
}

impl RpcRecordReader {
    #[allow(dead_code)]
    pub(crate) fn stdin() -> io::Result<Self> {
        Self::from_reader(std::io::stdin())
    }

    pub(crate) fn from_reader<R>(reader: R) -> io::Result<Self>
    where
        R: Read + Send + 'static,
    {
        let (sender, receiver) = tokio::sync::mpsc::channel(INPUT_CHANNEL_CAPACITY);
        let worker = std::thread::Builder::new()
            .name("huginn-rpc-stdin".into())
            .spawn(move || read_records(reader, sender))?;
        Ok(Self {
            receiver,
            _worker: worker,
            finished: false,
        })
    }

    pub(crate) async fn read_record(
        &mut self,
    ) -> std::result::Result<Option<String>, RpcReadError> {
        if self.finished {
            return Ok(None);
        }
        match self.receiver.recv().await {
            Some(Ok(Some(record))) => Ok(Some(record)),
            Some(Ok(None)) | None => {
                self.finished = true;
                Ok(None)
            }
            Some(Err(error)) => {
                self.finished = true;
                Err(error)
            }
        }
    }

    #[cfg(test)]
    #[allow(dead_code)]
    pub(crate) fn close(self) -> std::thread::Result<()> {
        let Self {
            receiver,
            _worker: worker,
            ..
        } = self;
        drop(receiver);
        worker.join()
    }
}

fn read_records<R: Read>(
    mut reader: R,
    sender: tokio::sync::mpsc::Sender<std::result::Result<Option<String>, RpcReadError>>,
) {
    let mut record = Vec::new();
    let mut chunk = [0; INPUT_CHUNK_BYTES];
    loop {
        let count = match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(count) => count,
            Err(_) => {
                let _ = sender.blocking_send(Err(RpcReadError::Io));
                return;
            }
        };
        for byte in &chunk[..count] {
            if *byte == b'\n' {
                if record.last() == Some(&b'\r') {
                    record.pop();
                }
                let bytes = std::mem::take(&mut record);
                let line = match String::from_utf8(bytes) {
                    Ok(line) => line,
                    Err(_) => {
                        let _ = sender.blocking_send(Err(RpcReadError::InvalidUtf8));
                        return;
                    }
                };
                if sender.blocking_send(Ok(Some(line))).is_err() {
                    return;
                }
            } else {
                if record.len() == MAX_RPC_REQUEST_BYTES {
                    let _ = sender.blocking_send(Err(RpcReadError::TooLarge));
                    return;
                }
                record.push(*byte);
            }
        }
    }
    if !record.is_empty() {
        if record.last() == Some(&b'\r') {
            record.pop();
        }
        let line = match String::from_utf8(record) {
            Ok(line) => line,
            Err(_) => {
                let _ = sender.blocking_send(Err(RpcReadError::InvalidUtf8));
                return;
            }
        };
        if sender.blocking_send(Ok(Some(line))).is_err() {
            return;
        }
    }
    let _ = sender.blocking_send(Ok(None));
}
