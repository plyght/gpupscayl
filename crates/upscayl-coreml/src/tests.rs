use crate::{export::encode, session::Session};
use coreml_proto::proto::{
    ActivationParams, FeatureDescription, Model, NeuralNetworkLayer,
    NeuralNetworkMultiArrayShapeMapping, activation_params::NonlinearityType,
    array_feature_type::ArrayDataType, convolution_layer_params::ConvolutionPaddingType,
    feature_type, model, neural_network_layer::Layer, padding_layer_params::PaddingType,
    reorganize_data_layer_params::ReorganizationType,
};
use prost::Message;
use std::{
    cell::Cell,
    rc::Rc,
    sync::atomic::{AtomicBool, Ordering},
};
use upscayl_inference::{Pulse, magic_kernel};

fn center_weights(values: &[f32]) -> Vec<f32> {
    let mut kernel = vec![0.0; 9 * values.len()];
    for (i, value) in values.iter().enumerate() {
        kernel[9 * i + 4] = *value;
    }
    kernel
}

fn network(scale: u32) -> Pulse {
    let channels = 2;
    let phases = (3 * scale * scale) as usize;
    Pulse {
        scale,
        channels,
        stem: center_weights(&[1.0, 0.0, 0.0, 0.0, 1.0, 0.0]),
        blocks: vec![
            [
                center_weights(&[1.0, 0.0, 0.0, -1.0]),
                center_weights(&[1.0, 0.0, 0.0, 1.0]),
            ];
            2
        ],
        head: center_weights(&[1.0, -1.0].repeat(phases)),
        bias: (0..phases).map(|i| i as f32 / 128.0).collect(),
    }
}

fn shape(feature: &FeatureDescription) -> &[i64] {
    let Some(feature_type::Type::MultiArrayType(array)) = &feature.r#type.as_ref().unwrap().r#type
    else {
        panic!("Expected a multi-array");
    };
    assert_eq!(array.data_type(), ArrayDataType::Float32);
    &array.shape
}

fn operation(layer: &NeuralNetworkLayer) -> &Layer {
    layer.layer.as_ref().unwrap()
}

#[test]
fn exports_nchw_graph_with_residuals_and_ordered_kernels() {
    for scale in [2, 4] {
        let bytes = encode(network(scale), 11, 7).unwrap();
        let model = Model::decode(&*bytes).unwrap();
        assert_eq!(model.specification_version, 5);
        let interface = model.description.unwrap();
        assert_eq!(interface.input[0].name, "input");
        assert_eq!(shape(&interface.input[0]), [1, 3, 7, 11]);
        assert_eq!(interface.output[0].name, "output");
        assert_eq!(
            shape(&interface.output[0]),
            [1, 3, 7 * i64::from(scale), 11 * i64::from(scale)]
        );
        let Some(model::Type::NeuralNetwork(nn)) = model.r#type else {
            panic!("Expected a neural network");
        };
        assert_eq!(
            nn.array_input_shape_mapping(),
            NeuralNetworkMultiArrayShapeMapping::ExactArrayMapping
        );
        let layers = nn.layers;
        assert_eq!(layers.len(), 15);
        let pulse = network(scale);
        let learned = [
            &pulse.stem,
            &pulse.blocks[0][0],
            &pulse.blocks[0][1],
            &pulse.blocks[1][0],
            &pulse.blocks[1][1],
            &pulse.head,
        ];
        for (index, kernel) in [0, 1, 3, 5, 7, 10].into_iter().zip(learned) {
            let Layer::Convolution(conv) = operation(&layers[index]) else {
                panic!("Expected a convolution");
            };
            assert_eq!(conv.kernel_size, [3, 3]);
            assert_eq!(conv.n_groups, 1);
            assert_eq!(conv.kernel_channels, if index == 0 { 3 } else { 2 });
            assert_eq!(
                conv.output_channels,
                if index == 10 {
                    pulse.bias.len() as u64
                } else {
                    2
                }
            );
            assert_eq!(conv.weights.as_ref().unwrap().float_value, *kernel);
            assert_eq!(conv.has_bias, index == 10);
            assert_eq!(
                conv.bias.as_ref().map(|w| &w.float_value),
                (index == 10).then_some(&pulse.bias)
            );
            assert!(matches!(
                conv.convolution_padding_type,
                Some(ConvolutionPaddingType::Same(_))
            ));
        }
        for i in [2, 6] {
            assert!(matches!(
                operation(&layers[i]),
                Layer::Activation(ActivationParams {
                    nonlinearity_type: Some(NonlinearityType::ReLu(_)),
                })
            ));
        }
        assert_eq!(layers[4].input, ["stem", "conv_0_2"]);
        assert_eq!(layers[8].input, ["block_0", "conv_1_2"]);
        assert_eq!(layers[9].input, ["stem", "block_1"]);
        assert_eq!(layers[10].input, ["features"]);
        assert_eq!(layers[11].input, ["input"]);
        let Layer::Padding(padding) = operation(&layers[11]) else {
            panic!("Missing edge padding");
        };
        assert!(matches!(
            padding.padding_type,
            Some(PaddingType::Replication(_))
        ));
        let edges = &padding.padding_amounts.as_ref().unwrap().border_amounts;
        assert_eq!(edges.len(), 2);
        assert!(
            edges
                .iter()
                .all(|edge| edge.start_edge_size == 2 && edge.end_edge_size == 2)
        );
        let Layer::Convolution(base) = operation(&layers[12]) else {
            panic!("Missing Magic Kernel Sharp base");
        };
        assert_eq!(layers[12].input, ["edges"]);
        assert_eq!(base.n_groups, 3);
        assert_eq!(base.kernel_channels, 1);
        assert_eq!(base.kernel_size, [5, 5]);
        assert_eq!(
            base.weights.as_ref().unwrap().float_value,
            magic_kernel(scale)
        );
        assert_eq!(layers[13].input, ["base", "detail"]);
        let Layer::ReorganizeData(shuffle) = operation(&layers[14]) else {
            panic!("Missing pixel shuffle");
        };
        assert_eq!(shuffle.mode(), ReorganizationType::PixelShuffle);
        assert_eq!(shuffle.block_size, u64::from(scale));
        assert_eq!(layers[14].input, ["phases"]);
        assert_eq!(layers[14].output, ["output"]);
    }
}

#[test]
fn empty_or_overflowing_tiles_are_rejected() {
    for (width, height) in [(0, 32), (32, 0), (u32::MAX, 10), (10, u32::MAX)] {
        assert!(encode(network(4), width, height).is_err());
    }
}

#[test]
fn equal_tiles_share_one_graph_until_their_dimensions_change() -> anyhow::Result<()> {
    let mut session = Session::new(network(4));
    assert_eq!((session.scale, session.overlap), (4, 32));
    let cancel = AtomicBool::new(false);
    let loads = Cell::new(0);
    let decode = |bytes: Vec<u8>| -> anyhow::Result<_> {
        loads.set(loads.get() + 1);
        Ok(Rc::new(Model::decode(&*bytes)?))
    };
    let reference = |model: &Rc<Model>| Ok(Rc::downgrade(model));
    let first = session.with_model((256, 96), &cancel, decode, reference)?;
    for _ in 0..8 {
        let reused = session.with_model((256, 96), &cancel, decode, reference)?;
        assert!(first.ptr_eq(&reused));
    }
    assert_eq!(loads.get(), 1);
    let second = session.with_model(
        (96, 256),
        &cancel,
        |bytes| {
            assert!(first.upgrade().is_none());
            decode(bytes)
        },
        |model| {
            let interface = model.description.as_ref().unwrap();
            assert_eq!(shape(&interface.input[0]), [1, 3, 256, 96]);
            assert_eq!(shape(&interface.output[0]), [1, 3, 1024, 384]);
            reference(model)
        },
    )?;
    assert_eq!(loads.get(), 2);
    drop(session);
    assert!(second.upgrade().is_none());
    Ok(())
}

#[test]
fn cancellation_prevents_loading_and_discards_an_interrupted_load() -> anyhow::Result<()> {
    let mut session = Session::new(network(2));
    let cancel = AtomicBool::new(true);
    let loads = Cell::new(0);
    let predictions = Cell::new(0);
    let load = |bytes: Vec<u8>| -> anyhow::Result<_> {
        loads.set(loads.get() + 1);
        Ok(Model::decode(&*bytes)?)
    };
    let read = |model: &Model| {
        predictions.set(predictions.get() + 1);
        Ok(model.specification_version)
    };
    let size = (32, 48);
    assert!(session.with_model(size, &cancel, load, read).is_err());
    assert_eq!((loads.get(), predictions.get()), (0, 0));
    cancel.store(false, Ordering::Relaxed);
    let interrupted = session.with_model(
        size,
        &cancel,
        |bytes| {
            let model = load(bytes)?;
            cancel.store(true, Ordering::Relaxed);
            Ok(model)
        },
        read,
    );
    assert!(interrupted.is_err());
    assert_eq!((loads.get(), predictions.get()), (1, 0));
    cancel.store(false, Ordering::Relaxed);
    assert_eq!(session.with_model(size, &cancel, load, read)?, 5);
    assert_eq!((loads.get(), predictions.get()), (2, 1));
    cancel.store(true, Ordering::Relaxed);
    assert!(session.with_model(size, &cancel, load, read).is_err());
    assert_eq!((loads.get(), predictions.get()), (2, 1));
    Ok(())
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[test]
fn native_prediction_reuses_compiled_graph_and_preserves_subpixel_order() {
    let cache = tempfile::tempdir().unwrap();
    let (w, h) = (32, 24);
    let rgb = [0.0625, 0.125, 0.25];
    let input = rgb
        .iter()
        .flat_map(|v| std::iter::repeat_n(*v, w * h))
        .collect::<Vec<_>>();
    for scale in [2, 4] {
        let bytes = encode(network(scale), w as u32, h as u32).unwrap();
        let compiled = crate::runtime::load(bytes.clone(), Some(cache.path().to_owned()))
            .unwrap()
            .compiled_path()
            .unwrap()
            .to_owned();
        assert!(compiled.starts_with(cache.path()));
        let model = crate::runtime::load(bytes, Some(cache.path().to_owned())).unwrap();
        assert_eq!(model.compiled_path(), Some(compiled.as_path()));
        let s = scale as usize;
        let out = crate::runtime::predict(&model, &input, w, h, s).unwrap();
        for (c, plane) in out.chunks_exact(w * s * h * s).enumerate() {
            for (i, &actual) in plane.iter().enumerate() {
                let phase = (c * s + i / (w * s) % s) * s + i % s;
                let expected = rgb[c] + 0.0625 + phase as f32 / 128.0;
                assert!(
                    (actual - expected).abs() < 0.002,
                    "{actual} versus {expected}"
                );
            }
        }
    }
}
