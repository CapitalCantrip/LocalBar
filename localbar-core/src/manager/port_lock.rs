use std::fs::File;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

const LOCK_EXTENSION: &str = "lock";

pub struct HeldPorts {
    ports: Vec<u16>,
    _locks: Vec<File>,
}

impl HeldPorts {
    pub fn wait_for(folder: &Path, mut ports: Vec<u16>) -> Result<Self, String> {
        ports.sort_unstable();
        ports.dedup();
        let locks = ports.iter().map(|port| lock(folder, *port)).collect::<Result<_, _>>()?;
        Ok(Self { ports, _locks: locks })
    }

    pub fn cover(&self, port: u16) -> bool {
        self.ports.contains(&port)
    }
}

pub fn lock_path(folder: &Path, port: u16) -> PathBuf {
    folder.join(port.to_string()).with_extension(LOCK_EXTENSION)
}

fn lock(folder: &Path, port: u16) -> Result<File, String> {
    lock_file(folder, port).map_err(|e| format!("couldn't lock port {port}: {e}"))
}

fn lock_file(folder: &Path, port: u16) -> std::io::Result<File> {
    std::fs::create_dir_all(folder)?;
    let file = File::options().write(true).create(true).truncate(false).open(lock_path(folder, port))?;
    loop {
        match file.lock() {
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            result => return result.map(|()| file),
        }
    }
}
