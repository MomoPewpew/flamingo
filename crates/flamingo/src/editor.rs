use crate::group;
use crate::params::PinkParams;
use crate::worker::{Shared, State};
use nih_plug::prelude::*;
use nih_plug_egui::egui::{self, Color32, RichText};
use nih_plug_egui::create_egui_editor;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

pub fn create(params: Arc<PinkParams>, shared: Arc<Shared>) -> Option<Box<dyn Editor>> {
    create_egui_editor(
        params.editor_state.clone(),
        (),
        |_, _| {},
        move |ctx, setter, _| {
            ctx.request_repaint_after(Duration::from_millis(100));
            let status = shared.status.lock().map(|s| s.clone()).unwrap_or_default();
            let learned = params.learned_db.load(Ordering::Relaxed);
            let limit = params.limit_hz.load(Ordering::Relaxed);
            let own_learn = params.learn.value();
            let learning = group::is_learning(&params);
            let group_on = group::group_learning();
            let (n_inst, n_joined) = group::member_counts();

            egui::CentralPanel::default().show(ctx, |ui| {
                ui.heading("Flamingo");
                let state_text = match status.state {
                    State::Starting => "calibrating…".to_string(),
                    State::Idle => "not learned yet: press Learn and play the song".to_string(),
                    State::Learning => format!(
                        "learning{}… {:.0} s recorded",
                        if own_learn { "" } else { " (Learn all)" },
                        status.seconds
                    ),
                    State::Learned => "learned".to_string(),
                    State::Silent => "nothing above the gate (-60 dBFS) was recorded".to_string(),
                };
                ui.label(state_text);
                ui.separator();

                // Learned gain readout.
                ui.horizontal(|ui| {
                    ui.label("Learned gain");
                    ui.label(RichText::new(format!("{learned:+.1} dB")).size(22.0).strong());
                });
                if let Some(p) = status.preview_db.filter(|_| learning) {
                    ui.label(format!("would become {p:+.1} dB"));
                } else if limit > 0.0 {
                    let by = if status.set_by.is_empty() {
                        String::new()
                    } else {
                        format!(" ({} window)", status.set_by)
                    };
                    ui.label(format!("limited by {} Hz{by}", fmt_hz(limit)));
                }

                let red = Color32::from_rgb(200, 60, 60);
                let green = Color32::from_rgb(70, 140, 90);
                let set_learn = |on: bool| {
                    setter.begin_set_parameter(&params.learn);
                    setter.set_parameter(&params.learn, on);
                    setter.end_set_parameter(&params.learn);
                };

                // This instance.
                ui.horizontal(|ui| {
                    let (txt, col) = if own_learn { ("■ Stop", red) } else { ("● Learn", green) };
                    if ui.add(egui::Button::new(RichText::new(txt).color(Color32::WHITE)).fill(col)).clicked() {
                        set_learn(!own_learn);
                    }
                    if ui.button("Reset").clicked() {
                        if own_learn {
                            set_learn(false);
                        }
                        shared.reset_request.store(true, Ordering::Relaxed);
                    }
                    ui.label("this track");
                });

                // Every instance in the session that joined.
                ui.horizontal(|ui| {
                    let (txt, col) = if group_on { ("■ Stop all", red) } else { ("● Learn all", green) };
                    if ui.add(egui::Button::new(RichText::new(txt).color(Color32::WHITE)).fill(col)).clicked() {
                        group::set_group_learning(!group_on);
                    }
                    if ui.button("Reset all").clicked() {
                        group::reset_all();
                    }
                    ui.label(format!("{n_joined} of {n_inst} instances"));
                });
                let mut join = params.join_group.value();
                if ui.checkbox(&mut join, "This track follows Learn all / Reset all").changed() {
                    setter.begin_set_parameter(&params.join_group);
                    setter.set_parameter(&params.join_group, join);
                    setter.end_set_parameter(&params.join_group);
                }
                ui.separator();

                egui::Grid::new("controls").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                    ui.label("Makeup");
                    float_slider(ui, &params.makeup, setter, -24.0..=24.0, 0.1, " dB");
                    ui.end_row();
                    ui.label("Role");
                    enum_combo(ui, "role", &params.role, setter);
                    ui.end_row();
                    ui.label("Tilt");
                    float_slider(ui, &params.tilt, setter, -9.0..=3.0, 0.1, " dB/oct");
                    ui.end_row();
                    ui.label("Percentile");
                    float_slider(ui, &params.percentile, setter, 80.0..=100.0, 0.5, " %");
                    ui.end_row();
                    ui.label("Band sum");
                    enum_combo(ui, "bandsum", &params.band_sum, setter);
                    ui.end_row();
                });
                ui.separator();

                let total = learned + params.makeup.value() + params.role.value().offset_db();
                ui.label(RichText::new(format!("Total gain {total:+.1} dB")).strong());
                if status.can_recompute && !learning {
                    ui.small("Tilt / percentile / band sum changes recompute from the last recording.");
                } else if status.state == State::Learned {
                    ui.small("Re-learn to apply analysis setting changes (recording isn't kept across reloads).");
                }
                if status.overflowed {
                    ui.colored_label(Color32::YELLOW, "Analysis fell behind; some audio was skipped.");
                }
            });
        },
    )
}

/// Slider with an editable number box. Unlike nih_plug_egui's ParamSlider, a typed value is
/// applied on Enter *and* when the box loses focus (some hosts keep Enter for themselves).
/// Right-click resets to the default.
fn float_slider(
    ui: &mut egui::Ui,
    param: &FloatParam,
    setter: &ParamSetter,
    range: std::ops::RangeInclusive<f32>,
    step: f64,
    suffix: &str,
) {
    let mut v = param.value();
    let resp = ui.add(
        egui::Slider::new(&mut v, range)
            .step_by(step)
            .fixed_decimals(1)
            .suffix(suffix)
            .clamping(egui::SliderClamping::Always),
    );
    if resp.drag_started() {
        setter.begin_set_parameter(param);
    }
    if resp.changed() {
        if resp.dragged() {
            setter.set_parameter(param, v);
        } else {
            // Typed value, click or arrow keys: one complete gesture.
            setter.begin_set_parameter(param);
            setter.set_parameter(param, v);
            setter.end_set_parameter(param);
        }
    }
    if resp.drag_stopped() {
        setter.end_set_parameter(param);
    }
    if resp.secondary_clicked() {
        setter.begin_set_parameter(param);
        setter.set_parameter(param, param.default_plain_value());
        setter.end_set_parameter(param);
    }
}

/// Dropdown for an enum parameter (the generic slider only accepts exact typed names).
fn enum_combo<T: Enum + PartialEq + 'static>(ui: &mut egui::Ui, id: &str, param: &EnumParam<T>, setter: &ParamSetter) {
    let names = T::variants();
    let current = param.value().to_index();
    egui::ComboBox::from_id_salt(id)
        .selected_text(names[current])
        .width(170.0)
        .show_ui(ui, |ui| {
            for (i, name) in names.iter().enumerate() {
                if ui.selectable_label(i == current, *name).clicked() && i != current {
                    setter.begin_set_parameter(param);
                    setter.set_parameter(param, T::from_index(i));
                    setter.end_set_parameter(param);
                }
            }
        });
}

fn fmt_hz(hz: f32) -> String {
    if hz >= 1000.0 { format!("{:.1}k", hz / 1000.0) } else { format!("{hz:.0}") }
}
