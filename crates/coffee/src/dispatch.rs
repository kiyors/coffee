use super::*;

pub(super) fn run() -> Result<ExitCode> {
    match Cli::parse().command {
        #[cfg(not(feature = "maint"))]
        Command::Doctor(_) => doctor::run(),
        #[cfg(feature = "maint")]
        Command::Doctor(args) => match args.subcommand {
            Some(DoctorSubcommand::Toolchains) => Ok(exit_from_bool(doctor::run_ok()?)),
            Some(DoctorSubcommand::System(sys_args)) => {
                Ok(exit_from_bool(doctor::system::run(&sys_args)))
            }
            None => {
                let sys_only = args.system || args.reap_candidates || args.strict || args.quiet;
                let run_toolchains = args.toolchains || !sys_only;
                let run_system = args.system || !args.toolchains;

                let mut ok = true;
                if run_toolchains {
                    if run_system && !args.quiet {
                        let color = std::io::IsTerminal::is_terminal(&std::io::stdout())
                            && !std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty())
                            && !std::env::var_os("TERM").is_some_and(|v| v == "dumb");
                        if color {
                            println!("\x1b[1;36mcoffee toolchain doctor\x1b[0m");
                        } else {
                            println!("coffee toolchain doctor");
                        }
                    }
                    ok &= doctor::run_ok()?;
                }
                if run_system {
                    if run_toolchains && !args.quiet {
                        println!();
                    }
                    let sys_args = doctor::system::DoctorArgs {
                        reap_candidates: args.reap_candidates,
                        strict: args.strict,
                        quiet: args.quiet,
                    };
                    ok &= doctor::system::run(&sys_args);
                }
                Ok(exit_from_bool(ok))
            }
        },
        Command::Init {
            force,
            directory,
            template,
        } => {
            if let Some(directory) = directory {
                templates::init(&directory, template.as_deref())?;
            } else {
                if template.is_some() {
                    anyhow::bail!(
                        "a template needs a directory: `coffee init <directory> [template]`"
                    );
                }
                init::run(&std::env::current_dir()?, force)?;
            }
            Ok(ExitCode::SUCCESS)
        }
        Command::Add { template } => {
            templates::add(template.as_deref())?;
            Ok(ExitCode::SUCCESS)
        }
        #[cfg(feature = "maint")]
        Command::ReapZombies(args) => Ok(exit_from_bool(reap::run(&args))),
        #[cfg(feature = "maint")]
        Command::Clean(args) => Ok(purge::run::run_clean(*args)),
        #[cfg(feature = "maint")]
        Command::Purge(args) => Ok(purge::run_purge(&args)),
        #[cfg(feature = "maint")]
        Command::Uninstall(args) => Ok(uninstall::run_uninstall(&args)),
        #[cfg(feature = "maint")]
        Command::SystemCleanup { .. } => Ok(clean::run_removed_system_cleanup()),
        #[cfg(feature = "maint")]
        Command::CleanTmp(args) => Ok(clean::run_legacy_tmp(args)),
        #[cfg(feature = "maint")]
        Command::CleanClutter(args) => Ok(clean::run_legacy_clutter(args)),
        #[cfg(feature = "maint")]
        Command::NixHelper => Ok(clean::run_nix_helper()),
        #[cfg(all(feature = "maint", target_os = "macos"))]
        Command::SystemHelper => Ok(clean::scopes::system::run_helper()),
        #[cfg(feature = "maint")]
        Command::Space(args) => Ok(exit_from_bool(space::run(&args))),
        #[cfg(feature = "maint")]
        Command::Up(args) => {
            #[cfg(feature = "net")]
            if let Some(what) = args.pins {
                let scope = update::parse_scope(&what)?;
                if args.check {
                    update::check(scope, &args.root)?;
                } else {
                    update::run(scope, None, &args.root)?;
                }
                return Ok(ExitCode::SUCCESS);
            }
            Ok(exit_from_bool(up::run(&args.local)))
        }
        #[cfg(feature = "maint")]
        Command::GenerateCompletion(args) => {
            let mut command = Cli::command();
            generate(
                args.shell,
                &mut command,
                args.bin_name,
                &mut std::io::stdout(),
            );
            Ok(ExitCode::SUCCESS)
        }
        #[cfg(not(feature = "net"))]
        Command::Missing(args) => anyhow::bail!(
            "`{}` is a maintainer command, left out of this build; run `nix run github:kiyors/coffee#coffee-full -- {}`",
            args[0],
            args.join(" ")
        ),
        #[cfg(feature = "net")]
        Command::Update {
            what,
            version,
            check,
            root,
        } => {
            let scope = update::parse_scope(&what)?;
            if check {
                if version.is_some() {
                    bail!("--check verifies the pinned versions, so --version cannot be used with it");
                }
                update::check(scope, &root)?;
            } else {
                update::run(scope, version, &root)?;
            }
            Ok(ExitCode::SUCCESS)
        }
        #[cfg(feature = "net")]
        Command::Pin(Pin::Rust { channel }) => {
            pin::run(&channel)?;
            Ok(ExitCode::SUCCESS)
        }
        #[cfg(feature = "net")]
        Command::Pin(Pin::Node { version }) => {
            pin::node(&version)?;
            Ok(ExitCode::SUCCESS)
        }
        #[cfg(feature = "net")]
        Command::Pin(Pin::Elm { version }) => {
            pin::elm(&version)?;
            Ok(ExitCode::SUCCESS)
        }
        #[cfg(feature = "net")]
        Command::Pin(Pin::Go { version }) => {
            pin::go(&version)?;
            Ok(ExitCode::SUCCESS)
        }
        #[cfg(feature = "net")]
        Command::Pin(Pin::Python { version }) => {
            pin::python(&version)?;
            Ok(ExitCode::SUCCESS)
        }
        // These three are accepted by clap only to reach the shared helper:
        // the user gets the reason and the policy doc, not "unknown command".
        #[cfg(feature = "net")]
        Command::Pin(Pin::Swift { .. }) => pin::unsupported("swift").map(|()| ExitCode::SUCCESS),
        #[cfg(feature = "net")]
        Command::Pin(Pin::Elixir { .. }) => pin::unsupported("elixir").map(|()| ExitCode::SUCCESS),
        #[cfg(feature = "net")]
        Command::Pin(Pin::Hashi { .. }) => pin::unsupported("hashi").map(|()| ExitCode::SUCCESS),
    }
}
