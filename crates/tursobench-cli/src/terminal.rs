//! A person at a terminal: the controlling terminal itself (`/dev/tty`),
//! never standard input, so piped or scripted input cannot answer for them.
use std::{
    fs::File,
    io::{BufRead, BufReader, Write},
    os::fd::AsRawFd,
};

pub struct Terminal {
    file: File,
}
impl Terminal {
    /// The controlling terminal, or why there is none.
    pub fn open() -> Result<Self, String> {
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/tty")
            .map_err(|_| "This needs a person at a terminal; there is no controlling terminal here. Use the approval card in TursoBench instead".to_owned())?;
        // SAFETY: isatty only inspects the descriptor.
        if unsafe { libc::isatty(file.as_raw_fd()) } != 1 {
            return Err("/dev/tty is not a terminal".into());
        }
        Ok(Self { file })
    }
    pub fn say(&mut self, text: &str) {
        let _ = writeln!(self.file, "{text}");
    }
    pub fn ask(&mut self, prompt: &str) -> String {
        let _ = write!(self.file, "{prompt}");
        let _ = self.file.flush();
        let mut line = String::new();
        let _ = BufReader::new(&self.file).read_line(&mut line);
        line.trim().to_owned()
    }
    /// Asks without echoing what is typed.
    pub fn secret(&mut self, prompt: &str) -> String {
        let fd = self.file.as_raw_fd();
        // SAFETY: termios calls on our own terminal descriptor, with the
        // original settings restored before returning.
        let saved = unsafe {
            let mut settings: libc::termios = std::mem::zeroed();
            if libc::tcgetattr(fd, &mut settings) != 0 {
                None
            } else {
                let original = settings;
                settings.c_lflag &= !libc::ECHO;
                libc::tcsetattr(fd, libc::TCSANOW, &settings);
                Some(original)
            }
        };
        let answer = self.ask(prompt);
        if let Some(original) = saved {
            // SAFETY: as above.
            unsafe { libc::tcsetattr(fd, libc::TCSANOW, &original) };
            self.say("");
        }
        answer
    }
}

/// Random bytes from the kernel, as hex.
pub fn random_hex(bytes: usize) -> Result<String, String> {
    use std::io::Read;
    let mut buffer = vec![0u8; bytes];
    File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut buffer))
        .map_err(|e| e.to_string())?;
    Ok(crate::cells::hex(&buffer))
}
