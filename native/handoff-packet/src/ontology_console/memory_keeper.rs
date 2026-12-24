//! The Memory Keeper server of one question: started, asked in its time and always ended.
use crate::plugin_scripts::{
    mk_query::{ChildHost, exchange, timeout, unavailable},
    ontology_check::{Doc, Result},
};
use std::{
    collections::BTreeMap,
    io::BufReader,
    process::{Child, Command, Stdio},
    sync::mpsc::{self, RecvTimeoutError},
    thread,
    time::{Duration, Instant},
};

#[cfg(unix)]
use crate::executor_process_unix::{
    child_exited, install_interrupts, interruption, signal_owned_group,
};

const TICK: Duration = Duration::from_millis(10);

#[derive(Default)]
pub(super) struct Server(Option<Child>);

impl ChildHost for Server {
    fn start(
        &mut self,
        command: &[String],
        cwd: &str,
        env: &BTreeMap<String, String>,
    ) -> Result<()> {
        let mut server = Command::new(&command[0]);
        server
            .args(&command[1..])
            .current_dir(cwd)
            .env_clear()
            .envs(env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            // A launcher may start more processes; they are ended together. The group does not
            // get the interrupt that a caller sends to ours, so this program has to stay.
            server.process_group(0);
            install_interrupts();
        }
        let server = server.spawn().map_err(|e| unavailable(e.to_string()))?;
        self.0 = Some(server);
        Ok(())
    }

    fn exchange(&mut self, seconds: f64, tool: &str, args: &Doc, name: &str) -> Result<Doc> {
        let pipes = self.0.as_mut().map(|s| (s.stdin.take(), s.stdout.take()));
        let Some((Some(mut input), Some(output))) = pipes else {
            return Err(unavailable("the server has no pipes"));
        };
        let (tool, args, name) = (tool.to_owned(), args.clone(), name.to_owned());
        let (sender, answer) = mpsc::channel();
        // The time also bounds a server that does not read its input.
        thread::spawn(move || {
            let mut output = BufReader::new(output);
            let _ = sender.send(exchange(&mut output, &mut input, &tool, &args, &name));
        });
        let limit = Duration::try_from_secs_f64(seconds).unwrap_or(Duration::MAX);
        let start = Instant::now();
        loop {
            match answer.recv_timeout(TICK) {
                Ok(result) => return result,
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(unavailable("the exchange ended early"));
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
            #[cfg(unix)]
            if interruption() != 0 {
                return Err(timeout());
            }
            if start.elapsed() >= limit {
                return Err(timeout());
            }
        }
    }

    fn finish(&mut self, timed_out: bool) {
        let Some(mut server) = self.0.take() else {
            return;
        };
        #[cfg(unix)]
        {
            if !timed_out {
                let _ = signal_owned_group(&server, libc::SIGTERM);
                let asked = Instant::now();
                while asked.elapsed() < Duration::from_millis(200)
                    && !child_exited(&server).unwrap_or(true)
                {
                    thread::sleep(TICK);
                }
            }
            let _ = signal_owned_group(&server, libc::SIGKILL);
        }
        #[cfg(not(unix))]
        let _ = timed_out;
        let _ = server.kill();
        let _ = server.wait();
    }
}
