pub fn route(
    ids: &[u64],
    xs: &[f32],
    ys: &[f32],
    zs: &[f32],
    mut send: impl FnMut(&[u64], &[f32], &[f32], &[f32]),
) {
    send(ids, xs, ys, zs);
    send(ids, ys, zs, xs);
    send(ids, zs, xs, ys);
}
