//! `frames <frames.json> <out dir> [times]`: draws each frame said there and saves its bytes (red,
//! green, blue times opacity, opacity) as `<name>.rgba`, to hold beside another drawing of the same
//! frames. With `times`, says how long each takes. A frame that says how much of a radius its
//! `pixel` covers is drawn as the app would; `more` are the other bodies of a symbol.

use std::time::Instant;

use kuvo_materials::{Eye, Figure, Material, Outline, Picture, Transform, VIEW};
use serde_json::Value;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let out = std::path::Path::new(&args[1]);
    std::fs::create_dir_all(out).unwrap();
    let frames: Value = serde_json::from_slice(&std::fs::read(&args[0]).unwrap()).unwrap();
    let n = |v: &Value| v.as_f64().unwrap_or(0.) as f32;
    let list = |v: &Value| -> Vec<f32> { v.as_array().unwrap().iter().map(n).collect() };
    for f in frames.as_array().unwrap() {
        let material = match f["material"].as_str().unwrap() {
            "plush" => Material::Plush,
            "sticker" => Material::Sticker,
            "matrix" => Material::Matrix,
            "yarn" => Material::Yarn,
            _ => continue,
        };
        let outline = |f: &Value| Outline(list(&f["radii"]).try_into().unwrap());
        let transform = |f: &Value| {
            let t = &f["transform"];
            Transform { x: n(&t["x"]), y: n(&t["y"]), sx: n(&t["scaleX"]), sy: n(&t["scaleY"]), roll: n(&t["roll"]) }
        };
        let whole = outline(f);
        let eyes: Vec<Eye> = f["eyes"].as_array().unwrap().iter().map(|e| Eye {
            x: n(&e["x"]), y: n(&e["y"]), width: n(&e["width"]), height: n(&e["height"]),
            basis: list(&e["matrix"]).try_into().unwrap(),
            points: e["points"].as_array().unwrap().iter().map(|p| (n(&p["x"]), n(&p["y"]))).collect(),
        }).collect();
        let (width, height) = (n(&f["width"]) as usize, n(&f["height"]) as usize);
        let figure = Figure {
            symbol: n(&f["symbol"]),
            edge: n(&f["edge"]),
            outline: &whole,
            transform: transform(f),
            eyes: &eyes,
            body: list(&f["body"]).try_into().unwrap(),
            ink: list(&f["ink"]).try_into().unwrap(),
            size: n(&f["size"]),
            clock: n(&f["clock"]),
        };
        let pixel = f["pixel"].as_f64().map_or(VIEW / width.min(height) as f32, |pixel| pixel as f32);
        let blank = || Picture::new(width, height, pixel);
        let mut picture = blank();
        material.draw(&mut picture, &figure);
        for part in f["more"].as_array().into_iter().flatten() {
            material.draw(&mut picture, &Figure { outline: &outline(part), transform: transform(part), size: n(&part["size"]), eyes: &[], ..figure });
        }
        let name = f["name"].as_str().unwrap();
        std::fs::write(out.join(format!("{name}.rgba")), picture.premultiplied()).unwrap();
        if args.len() > 2 {
            let mut best = [f32::MAX; 2];
            for _ in 0..20 {
                let mut picture = blank();
                let start = Instant::now();
                material.body(&mut picture, &figure);
                let body = start.elapsed().as_secs_f32();
                material.eyes(&mut picture, &figure);
                best = [best[0].min(body), best[1].min(start.elapsed().as_secs_f32() - body)];
            }
            // A move of about half a degree and half a pixel, and the bytes.
            let to = Transform { x: figure.transform.x + 0.5 * picture.pixel, roll: figure.transform.roll + 0.01, ..figure.transform };
            let mut more = [f32::MAX; 2];
            for _ in 0..20 {
                let start = Instant::now();
                let moved = picture.moved(figure.transform, to);
                let move_ = start.elapsed().as_secs_f32();
                std::hint::black_box(moved.bgra());
                more = [more[0].min(move_), more[1].min(start.elapsed().as_secs_f32() - move_)];
            }
            let mut again = blank();
            material.draw(&mut again, &Figure { transform: to, ..figure });
            let moved = picture.moved(figure.transform, to);
            let off: f32 = moved.data.iter().zip(&again.data).map(|(a, b)| (0..4).map(|i| (a[i] - b[i]).abs()).fold(0., f32::max)).sum::<f32>() / again.data.iter().filter(|p| p[3] > 0.).count() as f32;
            println!("{name} {width}x{height}: body {:.0} us, eyes {:.0} us, moved {:.0} us (differs {off:.1}), bytes {:.0} us", best[0] * 1e6, best[1] * 1e6, more[0] * 1e6, more[1] * 1e6);
        }
    }
}
