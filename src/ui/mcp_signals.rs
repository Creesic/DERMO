//! User-selected signals exposed together to MCP (`dermo_snapshot_mcp_watch_signals`).

use imgui::Ui;
use std::sync::{Arc, Mutex};

pub fn render_mcp_signals_window(
    ui: &Ui,
    open: &mut bool,
    watch: &Arc<Mutex<Vec<String>>>,
    charted_signals: &[String],
    add_buf: &mut String,
) {
    if !*open {
        return;
    }
    let mut stay = *open;
    ui.window("MCP Signals")
        .opened(&mut stay)
        .build(|| {
            ui.text_wrapped(
                "These signals are read together at the playhead via MCP (dermo_snapshot_mcp_watch_signals). \
                 Combine with dermo_seek_playback / dermo_step_playback to sample across time.",
            );
            ui.separator();
            if ui.button("Add charted signals") {
                if let Ok(mut w) = watch.lock() {
                    for k in charted_signals {
                        if !w.iter().any(|s| s == k) {
                            w.push(k.clone());
                        }
                    }
                }
            }
            ui.same_line();
            if ui.button("Clear all") {
                if let Ok(mut w) = watch.lock() {
                    w.clear();
                }
            }
            ui.input_text("Add signal", add_buf).build();
            ui.same_line();
            if ui.button("Add##mcp_watch_add") {
                let s = add_buf.trim();
                if !s.is_empty() {
                    if let Ok(mut w) = watch.lock() {
                        if !w.iter().any(|x| x == s) {
                            w.push(s.to_string());
                        }
                    }
                    add_buf.clear();
                }
            }
            ui.separator();
            let mut remove_idx: Option<usize> = None;
            if let Ok(w) = watch.lock() {
                if w.is_empty() {
                    ui.text_disabled("(no signals)");
                } else {
                    for (i, sig) in w.iter().enumerate() {
                        ui.text(sig);
                        ui.same_line();
                        if ui.button(&format!("Remove##mcp_rm_{i}")) {
                            remove_idx = Some(i);
                        }
                    }
                }
            }
            if let Some(i) = remove_idx {
                if let Ok(mut w) = watch.lock() {
                    if i < w.len() {
                        w.remove(i);
                    }
                }
            }
        });
    *open = stay;
}
