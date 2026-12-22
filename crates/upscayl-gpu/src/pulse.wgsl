struct Shape {
    width: u32,
    height: u32,
    columns: u32,
    blocks: u32,
    inputs: u32,
    outputs: u32,
    mode: u32,
    scale: u32,
}

@group(0) @binding(0) var<uniform> shape: Shape;
@group(0) @binding(1) var<storage, read> source: array<f32>;
@group(0) @binding(2) var<storage, read_write> destination: array<f32>;
@group(0) @binding(3) var<storage, read_write> stem: array<f32>;
@group(0) @binding(4) var<storage, read> original: array<f32>;
@group(0) @binding(5) var<storage, read> kernel: array<f32>;
@group(0) @binding(6) var<storage, read> features: array<vec4f>;
@group(0) @binding(7) var<storage, read> weights: array<vec4f>;
@group(0) @binding(8) var<storage, read_write> products: array<vec4f>;

struct Line {
    a: f32,
    b: f32,
    c: f32,
    d: f32,
    e: f32,
    f: f32,
}

fn transform(a: f32, b: f32, c: f32, d: f32, e: f32, f: f32) -> Line {
    return Line(
        4.0 * a - 5.0 * c + e,
        d + e - 4.0 * (b + c),
        e - d + 4.0 * (b - c),
        e - c + 2.0 * (d - b),
        e - c + 2.0 * (b - d),
        4.0 * b - 5.0 * d + f,
    );
}

fn read_value(row: u32, x: i32) -> f32 {
    if u32(x) >= shape.width {
        return 0.0;
    }
    return source[row + u32(x)];
}

fn read_row(channel: u32, x: i32, y: i32) -> Line {
    if u32(y) >= shape.height {
        return Line();
    }
    let row = (channel * shape.height + u32(y)) * shape.width;
    return transform(
        read_value(row, x), read_value(row, x + 1), read_value(row, x + 2),
        read_value(row, x + 3), read_value(row, x + 4), read_value(row, x + 5),
    );
}

fn store_column(start: u32, stride: u32, values: Line) {
    destination[start] = values.a;
    destination[start + stride] = values.b;
    destination[start + 2u * stride] = values.c;
    destination[start + 3u * stride] = values.d;
    destination[start + 4u * stride] = values.e;
    destination[start + 5u * stride] = values.f;
}

@compute @workgroup_size(64)
fn prepare(@builtin(global_invocation_id) id: vec3u) {
    let left = i32((id.x % shape.columns) * 4u) - 1;
    let top = i32((id.x / shape.columns) * 4u) - 1;
    if top + 1 >= i32(shape.height) {
        return;
    }
    let a = read_row(id.y, left, top);
    let b = read_row(id.y, left, top + 1);
    let c = read_row(id.y, left, top + 2);
    let d = read_row(id.y, left, top + 3);
    let e = read_row(id.y, left, top + 4);
    let f = read_row(id.y, left, top + 5);
    let start = id.y * shape.blocks + id.x;
    let step = shape.inputs * shape.blocks;
    let stride = 6u * step;
    store_column(start, stride, transform(a.a, b.a, c.a, d.a, e.a, f.a));
    store_column(start + step, stride, transform(a.b, b.b, c.b, d.b, e.b, f.b));
    store_column(start + 2u * step, stride, transform(a.c, b.c, c.c, d.c, e.c, f.c));
    store_column(start + 3u * step, stride, transform(a.d, b.d, c.d, d.d, e.d, f.d));
    store_column(start + 4u * step, stride, transform(a.e, b.e, c.e, d.e, e.e, f.e));
    store_column(start + 5u * step, stride, transform(a.f, b.f, c.f, d.f, e.f, f.f));
}

var<workgroup> left_matrix: array<vec4f, 64>;
var<workgroup> right_matrix: array<vec4f, 64>;

@compute @workgroup_size(8, 8)
fn multiply(
    @builtin(global_invocation_id) id: vec3u,
    @builtin(local_invocation_id) local: vec3u,
    @builtin(workgroup_id) group: vec3u,
) {
    let out_groups = (shape.outputs + 3u) / 4u;
    let block_groups = shape.blocks / 4u;
    let slot = local.y * 8u + local.x;
    let out_group = group.y * 8u + local.x;
    var a = vec4f(0.0);
    var b = vec4f(0.0);
    var c = vec4f(0.0);
    var d = vec4f(0.0);
    for (var i = 0u; i < shape.inputs; i += 8u) {
        let input_channel = i + local.y;
        let row = id.z * shape.inputs + input_channel;
        if input_channel < shape.inputs && out_group < out_groups {
            left_matrix[slot] = weights[row * out_groups + out_group];
        } else {
            left_matrix[slot] = vec4f(0.0);
        }
        if input_channel < shape.inputs {
            right_matrix[slot] = features[row * block_groups + id.x];
        } else {
            right_matrix[slot] = vec4f(0.0);
        }
        workgroupBarrier();
        for (var j = 0u; j < 64u; j += 8u) {
            let lhs = left_matrix[j + local.y];
            let rhs = right_matrix[j + local.x];
            a = fma(vec4f(lhs.x), rhs, a);
            b = fma(vec4f(lhs.y), rhs, b);
            c = fma(vec4f(lhs.z), rhs, c);
            d = fma(vec4f(lhs.w), rhs, d);
        }
        workgroupBarrier();
    }
    if id.y < out_groups {
        let start = (id.z * out_groups + id.y) * shape.blocks + id.x;
        products[start] = a;
        products[start + block_groups] = b;
        products[start + 2u * block_groups] = c;
        products[start + 3u * block_groups] = d;
    }
}

fn restore_row(start: u32, step: u32) -> vec4f {
    let a = source[start];
    let b = source[start + step];
    let c = source[start + 2u * step];
    let d = source[start + 3u * step];
    let e = source[start + 4u * step];
    let f = source[start + 5u * step];
    return vec4f(
        a + b + c + d + e,
        b - c + 2.0 * (d - e),
        b + c + 4.0 * (d + e),
        b - c + 8.0 * (d - e) + f,
    );
}

fn write_row(channel: u32, x: u32, y: u32, values: vec4f) {
    if y >= shape.height {
        return;
    }
    let row = (channel * shape.height + y) * shape.width + x;
    for (var dx = 0u; dx < min(4u, shape.width - x); dx++) {
        let pos = row + dx;
        var value = values[dx];
        switch shape.mode {
            case 0u: { stem[pos] = value; }
            case 1u: { value = max(value, 0.0); }
            case 2u: { value += destination[pos]; }
            case 3u: { value = (value + destination[pos]) + stem[pos]; }
            default: {}
        }
        destination[pos] = value;
    }
}

@compute @workgroup_size(64)
fn restore(@builtin(global_invocation_id) id: vec3u) {
    let x = (id.x % shape.columns) * 4u;
    let y = (id.x / shape.columns) * 4u;
    if y >= shape.height {
        return;
    }
    let start = id.y * shape.blocks + id.x;
    let step = ((shape.outputs + 3u) / 4u) * 4u * shape.blocks;
    let stride = 6u * step;
    let a = restore_row(start, step);
    let b = restore_row(start + stride, step);
    let c = restore_row(start + 2u * stride, step);
    let d = restore_row(start + 3u * stride, step);
    let e = restore_row(start + 4u * stride, step);
    let f = restore_row(start + 5u * stride, step);
    write_row(id.y, x, y, a + b + c + d + e);
    write_row(id.y, x, y + 1u, b - c + 2.0 * (d - e));
    write_row(id.y, x, y + 2u, b + c + 4.0 * (d + e));
    write_row(id.y, x, y + 3u, b - c + 8.0 * (d - e) + f);
}

@compute @workgroup_size(8, 8)
fn reconstruct(@builtin(global_invocation_id) id: vec3u) {
    let scale = shape.scale;
    let x = id.x / scale;
    let y = id.y / scale;
    if x >= shape.width || y >= shape.height {
        return;
    }
    let phase = (id.z * scale + id.y % scale) * scale + id.x % scale;
    let bias = kernel[3u * scale * scale * 25u + phase];
    let residual = source[(phase * shape.height + y) * shape.width + x];
    var base = 0.0;
    for (var dy = 0u; dy < 5u; dy++) {
        let sy = clamp(y + dy, 2u, shape.height + 1u) - 2u;
        let row = (id.z * shape.height + sy) * shape.width;
        for (var dx = 0u; dx < 5u; dx++) {
            let sx = clamp(x + dx, 2u, shape.width + 1u) - 2u;
            base += original[row + sx] * kernel[phase * 25u + dy * 5u + dx];
        }
    }
    let out_row = id.z * shape.height * scale + id.y;
    destination[out_row * shape.width * scale + id.x] = base + (residual + bias);
}
