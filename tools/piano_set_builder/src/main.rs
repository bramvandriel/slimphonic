//! Cuts a small Slim Piano sound set out of a large sampled source and writes its manifest.
//! Offline and never shipped; the source is only read, and the output goes where `--out` says.

mod cli;
mod cut;
mod encode;
mod loops;
mod mda;
mod measure;
mod noises;
mod partials;
mod select;
mod set;
mod sustained;
mod tail;
mod texts;

#[cfg(test)]
mod cli_tests;
#[cfg(test)]
mod cut_tests;
#[cfg(test)]
mod encode_tests;
#[cfg(test)]
mod loops_tests;
#[cfg(test)]
mod mda_tests;
#[cfg(test)]
mod measure_tests;
#[cfg(test)]
mod noises_tests;
#[cfg(test)]
mod select_tests;
#[cfg(test)]
mod set_tests;
#[cfg(test)]
mod sustained_tests;
#[cfg(test)]
mod tail_tests;
#[cfg(test)]
mod texts_tests;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = cli::parse_args(&args).and_then(|a| {
        let (m, log) = set::build(&a)?;
        texts::write(&m.name, &a.out)?;
        Ok((a, m, log))
    });
    match result {
        Ok((args, m, log)) => {
            log.iter().for_each(|line| eprintln!("note: {line}"));
            let files: usize = m.roots.iter().map(|r| r.samples.len()).sum();
            println!(
                "wrote {files} files and manifest.json to {}",
                args.out.display()
            );
        }
        Err(e) => {
            eprintln!("piano_set_builder: {e}\n{}", cli::USAGE);
            std::process::exit(1);
        }
    }
}
