//! Bounded, deterministic graph geometry. No native handles or image contracts.
use anyhow::{Result, ensure};
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct Node {
    pub id: String,
    pub label: String,
    pub kind: String,
}
#[derive(Clone, Debug, Deserialize)]
pub(crate) struct Edge {
    pub from: String,
    pub to: String,
    pub kind: String,
}
#[derive(Clone, Debug, Deserialize)]
pub(crate) struct Graph {
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
    #[serde(default)]
    pub selected: Option<String>,
}
impl Graph {
    pub fn parse(value: &Value) -> Result<Self> {
        let mut graph: Self = serde_json::from_value(value.clone())?;
        ensure!(
            graph.nodes.len() <= 512 && graph.edges.len() <= 4096,
            "graph exceeds display limits"
        );
        let mut ids = HashSet::new();
        for node in &graph.nodes {
            ensure!(
                !node.id.is_empty() && ids.insert(node.id.as_str()),
                "duplicate or empty graph node ID"
            );
            ensure!(
                node.label.chars().count() <= 1024,
                "graph label exceeds display limit"
            );
        }
        ensure!(
            graph
                .edges
                .iter()
                .all(|e| ids.contains(e.from.as_str()) && ids.contains(e.to.as_str())),
            "dangling graph edge"
        );
        ensure!(
            graph
                .selected
                .as_ref()
                .is_none_or(|id| ids.contains(id.as_str())),
            "unknown selected graph node"
        );
        graph.nodes.sort_by(|a, b| a.id.cmp(&b.id));
        graph
            .edges
            .sort_by(|a, b| (&a.from, &a.to, &a.kind).cmp(&(&b.from, &b.to, &b.kind)));
        Ok(graph)
    }
    // Fibonacci sphere gives an order-independent, bounded layout without a
    // stochastic solver. Sorting opaque IDs makes ordinary frames stable.
    pub fn positions(&self) -> BTreeMap<String, [f64; 3]> {
        self.nodes
            .iter()
            .enumerate()
            .map(|(i, node)| {
                let y = if self.nodes.len() == 1 {
                    0.0
                } else {
                    1.0 - 2.0 * (i as f64 + 0.5) / self.nodes.len() as f64
                };
                let radius = (1.0 - y * y).sqrt();
                let angle = i as f64 * 2.399963229728653;
                (
                    node.id.clone(),
                    [radius * angle.cos(), y, radius * angle.sin()],
                )
            })
            .collect()
    }
}
#[derive(Clone, Copy, Debug)]
pub(crate) struct Camera {
    pub yaw: f64,
    pub pitch: f64,
    pub zoom: f64,
}
impl Default for Camera {
    fn default() -> Self {
        Self {
            yaw: 0.3,
            pitch: -0.2,
            zoom: 1.0,
        }
    }
}
impl Camera {
    pub fn rotate(&mut self, dx: f64, dy: f64) {
        self.yaw = (self.yaw + dx * 0.008) % std::f64::consts::TAU;
        self.pitch = (self.pitch + dy * 0.008).clamp(-1.5, 1.5);
    }
    pub fn zoom(&mut self, steps: f64) {
        self.zoom = (self.zoom * (steps * 0.12).exp()).clamp(0.35, 3.0);
    }
    pub fn project(&self, p: [f64; 3], width: f64, height: f64) -> [f64; 3] {
        let x = p[0] * self.yaw.cos() + p[2] * self.yaw.sin();
        let z = -p[0] * self.yaw.sin() + p[2] * self.yaw.cos();
        let y = p[1] * self.pitch.cos() - z * self.pitch.sin();
        let depth = p[1] * self.pitch.sin() + z * self.pitch.cos();
        let scale = width.min(height).max(1.0) * 0.32 * self.zoom * 3.5 / (3.5 - depth);
        [width / 2.0 + x * scale, height / 2.0 + y * scale, depth]
    }
}
pub(crate) fn pick(points: &[(String, [f64; 3])], x: f64, y: f64, radius: f64) -> Option<String> {
    points
        .iter()
        .filter(|(_, p)| (p[0] - x).powi(2) + (p[1] - y).powi(2) <= radius * radius)
        .max_by(|a, b| a.1[2].total_cmp(&b.1[2]))
        .map(|(id, _)| id.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn parser_checks_identity_and_references() {
        assert!(Graph::parse(&json!({"nodes":[{"id":"opaque/🙂","label":"Node","kind":"future"}],"edges":[],"selected":"opaque/🙂"})).is_ok());
        assert!(
            Graph::parse(
                &json!({"nodes":[],"edges":[{"from":"missing","to":"missing","kind":"relates"}]})
            )
            .is_err()
        );
        assert!(Graph::parse(&json!({"nodes":[{"id":"a","label":"A","kind":"code"},{"id":"a","label":"B","kind":"code"}],"edges":[]})).is_err());
        assert!(Graph::parse(&json!({"nodes":[],"edges":[],"selected":"missing"})).is_err());
        assert!(
            Graph::parse(&json!({"nodes":[],"edges":[]}))
                .unwrap()
                .positions()
                .is_empty()
        );
    }
    #[test]
    fn geometry_is_deterministic_bounded_and_pick_prefers_front() {
        let graph = Graph::parse(&json!({"nodes":[{"id":"b","label":"B","kind":"code"},{"id":"a","label":"A","kind":"knowledge"}],"edges":[]})).unwrap();
        let reversed = Graph::parse(&json!({"nodes":[{"id":"a","label":"Renamed","kind":"tool"},{"id":"b","label":"B","kind":"code"}],"edges":[]})).unwrap();
        assert_eq!(graph.positions(), reversed.positions());
        for p in graph.positions().values() {
            assert!((p.iter().map(|v| v * v).sum::<f64>() - 1.0).abs() < 1e-10);
        }
        let mut camera = Camera::default();
        camera.zoom(100.0);
        camera.rotate(1000.0, 1000.0);
        assert_eq!(camera.zoom, 3.0);
        camera.zoom(-100.0);
        assert_eq!(camera.zoom, 0.35);
        for p in graph.positions().values() {
            assert!(
                camera
                    .project(*p, 640.0, 480.0)
                    .iter()
                    .all(|v| v.is_finite())
            );
        }
        assert_eq!(
            pick(
                &[
                    ("back".into(), [1.0, 1.0, -1.0]),
                    ("front".into(), [1.0, 1.0, 1.0])
                ],
                1.0,
                1.0,
                12.0
            ),
            Some("front".into())
        );
        assert_eq!(pick(&[], 1.0, 1.0, 12.0), None);
        assert_eq!(
            pick(&[("far".into(), [100.0, 100.0, 1.0])], 1.0, 1.0, 12.0),
            None
        );
    }
}
