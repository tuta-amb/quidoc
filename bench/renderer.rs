//! Opt-in release microbenchmarks. Run with one test thread and an idle machine.
use super::*;
use std::hint::black_box;

fn median<T>(n: usize, mut sample: impl FnMut() -> T) -> Duration {
    let mut samples: Vec<_> = (0..n + 3)
        .filter_map(|i| {
            let start = Instant::now();
            let result = black_box(sample());
            let duration = start.elapsed();
            drop(result);
            (i >= 3).then_some(duration)
        })
        .collect();
    samples.sort_unstable();
    samples[n / 2]
}

#[test]
#[ignore = "performance measurement"]
fn render_costs() {
    let paragraph = format!(
        "# Heading\n\n{}",
        "A long paragraph with repeated text. ".repeat(2000)
    );
    let report = format!(
        "# Heading\n\n{}",
        "A short paragraph about some command output.\n\n".repeat(90000)
    );
    let parse = |input| crate::document::parse(input, Format::Markdown, false, false);
    let mut pixels = vec![0; 1000 * 740];
    let draw_cold = (0..53).filter_map(|i| {
        let mut view =
            Renderer::new(Config::default(), Format::Markdown, parse(&paragraph)).unwrap();
        view.resize(1000, 740, 1.);
        let start = Instant::now();
        view.draw(&mut pixels);
        black_box(&pixels);
        (i >= 3).then(|| start.elapsed())
    });
    let mut draw_cold: Vec<_> = draw_cold.collect();
    draw_cold.sort_unstable();
    println!("cold draw, long paragraph: {:?}", draw_cold[25]);

    let mut view = Renderer::new(Config::default(), Format::Markdown, parse(&report)).unwrap();
    view.resize(1000, 740, 1.);
    view.end();
    view.draw(&mut pixels);
    let redraw = median(120, || {
        view.scroll_by(-4.);
        view.draw(&mut pixels);
        black_box(&pixels);
    });
    let scan = median(120, || black_box(&mut view).next_images());
    let parse_full = median(15, || parse(black_box(&report)));
    println!(
        "warm paint while scrolling: {redraw:?}; image scan after End: {scan:?}; 4 MiB parse: {parse_full:?}"
    );
}
