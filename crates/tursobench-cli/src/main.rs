fn main() {
    let args: Vec<String> = match std::env::args_os()
        .skip(1)
        .map(|a| a.into_string())
        .collect::<Result<_, _>>()
    {
        Ok(args) => args,
        Err(_) => {
            eprintln!("error: arguments must be UTF-8");
            std::process::exit(2);
        }
    };
    std::process::exit(i32::from(tursobench_cli::run::main(args)));
}
