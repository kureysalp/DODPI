//! The command line.

use dodpi_core::EngineConfig;

pub const USAGE: &str = "\
Usage: dodpi-service <command>

  run [--dns ADDR:PORT] [--relay-ip IP] [--relay-ports PORT,PORT]
                    Run in this window, without touching the Windows DNS policy
  status            Show whether the service runs and starts with Windows
  install [--autostart on|off] [--start]
                    Install or update the service (administrator)
  uninstall         Remove the service and everything it added (administrator)
  start             Start the installed service
  stop              Stop it
  autostart on|off  Start the service with Windows or not (administrator)
  service           Used by the Windows service manager
  help              Show this text";

#[derive(Debug)]
#[cfg_attr(not(windows), allow(dead_code))] // most commands do nothing there
pub enum Command {
    Help,
    Run(EngineConfig),
    Status,
    Install {
        autostart: Option<bool>,
        start: bool,
    },
    Uninstall,
    Start,
    Stop,
    Autostart(bool),
    Service,
}

pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Command, String> {
    let mut args = args.into_iter();
    let name = args.next().ok_or("A command is missing.")?;
    let command = match name.as_str() {
        "help" | "--help" | "-h" => Command::Help,
        "run" => Command::Run(parse_run(&mut args)?),
        "status" => Command::Status,
        "install" => {
            let (mut autostart, mut start) = (None, false);
            while let Some(option) = args.next() {
                match option.as_str() {
                    "--autostart" => autostart = Some(on_off(args.next())?),
                    "--start" => start = true,
                    _ => return Err(unknown(&option)),
                }
            }
            Command::Install { autostart, start }
        }
        "uninstall" => Command::Uninstall,
        "start" => Command::Start,
        "stop" => Command::Stop,
        "autostart" => Command::Autostart(on_off(args.next())?),
        "service" => Command::Service,
        _ => return Err(format!("Unknown command: {name}")),
    };
    match args.next() {
        Some(extra) => Err(unknown(&extra)),
        None => Ok(command),
    }
}

fn parse_run(args: &mut impl Iterator<Item = String>) -> Result<EngineConfig, String> {
    let mut config = EngineConfig::default();
    while let Some(option) = args.next() {
        let mut value = || args.next().ok_or(format!("{option} needs a value."));
        match option.as_str() {
            "--dns" => {
                let value = value()?;
                config.dns_addr = value
                    .parse()
                    .map_err(|_| format!("Not an address and port: {value}"))?;
            }
            "--relay-ip" => {
                let value = value()?;
                config.relay_ip = value
                    .parse()
                    .map_err(|_| format!("Not an IPv4 address: {value}"))?;
            }
            "--relay-ports" => {
                let value = value()?;
                config.relay_ports = value
                    .split(',')
                    .map(str::parse)
                    .collect::<Result<_, _>>()
                    .map_err(|_| format!("Not a list of ports: {value}"))?;
            }
            _ => return Err(unknown(&option)),
        }
    }
    Ok(config)
}

fn on_off(value: Option<String>) -> Result<bool, String> {
    match value.as_deref() {
        Some("on") => Ok(true),
        Some("off") => Ok(false),
        _ => Err("Say \"on\" or \"off\" for autostart.".into()),
    }
}

fn unknown(argument: &str) -> String {
    format!("Unknown argument: {argument}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(line: &str) -> Result<Command, String> {
        super::parse(line.split_whitespace().map(str::to_owned))
    }

    #[test]
    fn simple_commands() {
        assert!(matches!(parse("status"), Ok(Command::Status)));
        assert!(matches!(parse("uninstall"), Ok(Command::Uninstall)));
        assert!(matches!(parse("start"), Ok(Command::Start)));
        assert!(matches!(parse("stop"), Ok(Command::Stop)));
        assert!(matches!(parse("service"), Ok(Command::Service)));
        assert!(matches!(parse("--help"), Ok(Command::Help)));
        assert!(matches!(
            parse("autostart on"),
            Ok(Command::Autostart(true))
        ));
        assert!(matches!(
            parse("autostart off"),
            Ok(Command::Autostart(false))
        ));
    }

    #[test]
    fn install_options() {
        let install = |line| match parse(line).unwrap() {
            Command::Install { autostart, start } => (autostart, start),
            other => panic!("{other:?}"),
        };
        assert_eq!(install("install"), (None, false));
        assert_eq!(install("install --start"), (None, true));
        assert_eq!(install("install --autostart on"), (Some(true), false));
        assert_eq!(
            install("install --start --autostart off"),
            (Some(false), true)
        );
    }

    #[test]
    fn run_options() {
        let Ok(Command::Run(config)) = parse("run") else {
            panic!();
        };
        assert_eq!(config.dns_addr, EngineConfig::default().dns_addr);

        let line = "run --dns 127.0.0.1:5353 --relay-ip 127.0.0.2 --relay-ports 8443,9443";
        let Ok(Command::Run(config)) = parse(line) else {
            panic!();
        };
        assert_eq!(config.dns_addr.to_string(), "127.0.0.1:5353");
        assert_eq!(config.relay_ip.to_string(), "127.0.0.2");
        assert_eq!(config.relay_ports, [8443, 9443]);
    }

    #[test]
    fn bad_input_is_refused() {
        for line in [
            "",
            "nope",
            "status now",
            "autostart",
            "autostart yes",
            "install --autostart",
            "install --autostart --start",
            "install --quick",
            "run --dns",
            "run --dns 127.0.0.1",
            "run --relay-ip ::1",
            "run --relay-ports 443,",
            "run --relay-ports 70000",
        ] {
            assert!(parse(line).is_err(), "{line:?} was accepted");
        }
    }
}
