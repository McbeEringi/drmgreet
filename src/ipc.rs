use crate::Result;
use serde_json::{json, Value};
use std::{
    env,
    io::{Read, Write},
    os::unix::net::UnixStream,
    thread,
    time::Duration,
};

pub(crate) enum Connection {
    Preview(Duration),
    Greetd(UnixStream),
}

impl Connection {
    pub(crate) fn open(preview_delay: Option<Duration>) -> Result<Self> {
        if let Some(delay) = preview_delay {
            Ok(Self::Preview(delay))
        } else {
            let path = env::var_os("GREETD_SOCK").ok_or("GREETD_SOCK is not set")?;
            Ok(Self::Greetd(UnixStream::connect(path)?))
        }
    }

    pub(crate) fn try_clone(&self) -> Result<Self> {
        Ok(match self {
            Self::Preview(delay) => Self::Preview(*delay),
            Self::Greetd(socket) => Self::Greetd(socket.try_clone()?),
        })
    }

    pub(crate) fn send(&mut self, message: Value) -> Result<Value> {
        match self {
            Self::Preview(delay) => {
                if message["type"] == "post_auth_message_response" {
                    thread::sleep(*delay);
                }
                preview_reply(message)
            }
            Self::Greetd(socket) => request(socket, message),
        }
    }
}

fn request(socket: &mut UnixStream, message: Value) -> Result<Value> {
    let payload = serde_json::to_vec(&message)?;
    socket.write_all(&u32::try_from(payload.len())?.to_ne_bytes())?;
    socket.write_all(&payload)?;
    let mut size = [0; 4];
    socket.read_exact(&mut size)?;
    let size = u32::from_ne_bytes(size) as usize;
    if size > 1024 * 1024 {
        return Err("greetd response is too large".into());
    }
    let mut payload = vec![0; size];
    socket.read_exact(&mut payload)?;
    Ok(serde_json::from_slice(&payload)?)
}

fn preview_reply(message: Value) -> Result<Value> {
    Ok(match message["type"].as_str() {
        Some("create_session") => json!({
            "type":"auth_message","auth_message_type":"secret","auth_message":"Password:"
        }),
        Some("post_auth_message_response") if message["response"] != "demo" => json!({
            "type":"error","error_type":"auth_error","description":"Demo password is demo."
        }),
        Some("post_auth_message_response" | "start_session" | "cancel_session") => {
            json!({"type":"success"})
        }
        _ => return Err("unknown preview request".into()),
    })
}
