use anyhow::{Result, ensure};
use coreml_proto::proto::{
    ActivationParams, ActivationReLu, AddLayerParams, ArrayFeatureType, BorderAmounts,
    ConvolutionLayerParams, FeatureDescription, FeatureType, Model, ModelDescription,
    NeuralNetwork, NeuralNetworkImageShapeMapping, NeuralNetworkLayer,
    NeuralNetworkMultiArrayShapeMapping, PaddingLayerParams, ReorganizeDataLayerParams,
    SamePadding, ValidPadding, WeightParams,
    activation_params::NonlinearityType,
    array_feature_type::ArrayDataType,
    border_amounts::EdgeSizes,
    convolution_layer_params::ConvolutionPaddingType,
    feature_type, model,
    neural_network_layer::Layer,
    padding_layer_params::{PaddingReplication, PaddingType},
    reorganize_data_layer_params::ReorganizationType,
};
use prost::Message;
use std::path::Path;
use upscayl_inference::{Pulse, magic_kernel};

pub fn export_model(weights: &Path, width: u32, height: u32) -> Result<Vec<u8>> {
    encode(Pulse::load(weights)?, width, height)
}

fn feature(name: &str, width: u32, height: u32) -> FeatureDescription {
    let array = ArrayFeatureType {
        shape: vec![1, 3, i64::from(height), i64::from(width)],
        data_type: ArrayDataType::Float32 as i32,
        ..Default::default()
    };
    FeatureDescription {
        name: name.into(),
        r#type: Some(FeatureType {
            r#type: Some(feature_type::Type::MultiArrayType(array)),
            is_optional: false,
        }),
        ..Default::default()
    }
}

fn layer(name: &str, inputs: &[&str], op: Layer) -> NeuralNetworkLayer {
    NeuralNetworkLayer {
        name: name.into(),
        input: inputs.iter().map(|&s| s.to_owned()).collect(),
        output: vec![name.into()],
        layer: Some(op),
        ..Default::default()
    }
}

fn weights(float_value: Vec<f32>) -> WeightParams {
    WeightParams {
        float_value,
        ..Default::default()
    }
}

fn conv(input: usize, output: usize, kernel: Vec<f32>, bias: Option<Vec<f32>>) -> Layer {
    Layer::Convolution(ConvolutionLayerParams {
        kernel_channels: input as u64,
        output_channels: output as u64,
        n_groups: 1,
        kernel_size: vec![3, 3],
        stride: vec![1, 1],
        dilation_factor: vec![1, 1],
        convolution_padding_type: Some(ConvolutionPaddingType::Same(SamePadding::default())),
        weights: Some(weights(kernel)),
        has_bias: bias.is_some(),
        bias: bias.map(weights),
        ..Default::default()
    })
}

fn replicate_edges() -> Layer {
    let sides = EdgeSizes {
        start_edge_size: 2,
        end_edge_size: 2,
    };
    Layer::Padding(PaddingLayerParams {
        padding_amounts: Some(BorderAmounts {
            border_amounts: vec![sides; 2],
        }),
        padding_type: Some(PaddingType::Replication(PaddingReplication {})),
    })
}

fn base(scale: u32) -> Layer {
    Layer::Convolution(ConvolutionLayerParams {
        kernel_channels: 1,
        output_channels: u64::from(3 * scale * scale),
        n_groups: 3,
        kernel_size: vec![5, 5],
        stride: vec![1, 1],
        dilation_factor: vec![1, 1],
        convolution_padding_type: Some(ConvolutionPaddingType::Valid(ValidPadding::default())),
        weights: Some(weights(magic_kernel(scale))),
        ..Default::default()
    })
}

fn add() -> Layer {
    Layer::Add(AddLayerParams::default())
}

pub(super) fn encode(pulse: Pulse, width: u32, height: u32) -> Result<Vec<u8>> {
    let scale = pulse.scale;
    serialize(&mut graph(pulse), scale, width, height)
}

pub(super) fn serialize(model: &mut Model, scale: u32, width: u32, height: u32) -> Result<Vec<u8>> {
    ensure!(width > 0 && height > 0, "Core ML needs a nonempty tile");
    let out_width = width.checked_mul(scale);
    let out_height = height.checked_mul(scale);
    let (Some(out_width), Some(out_height)) = (out_width, out_height) else {
        anyhow::bail!("Core ML tile dimensions are too large");
    };
    model.description = Some(ModelDescription {
        input: vec![feature("input", width, height)],
        output: vec![feature("output", out_width, out_height)],
        ..Default::default()
    });
    Ok(model.encode_to_vec())
}

pub(super) fn graph(pulse: Pulse) -> Model {
    let scale = pulse.scale;
    let channels = pulse.channels;
    let mut layers = vec![layer(
        "stem",
        &["input"],
        conv(3, channels, pulse.stem, None),
    )];
    let mut last = String::from("stem");
    for (index, [first, second]) in pulse.blocks.into_iter().enumerate() {
        let c1 = format!("conv_{index}_1");
        let relu = format!("relu_{index}");
        let c2 = format!("conv_{index}_2");
        let skip = format!("block_{index}");
        layers.push(layer(&c1, &[&last], conv(channels, channels, first, None)));
        layers.push(layer(
            &relu,
            &[&c1],
            Layer::Activation(ActivationParams {
                nonlinearity_type: Some(NonlinearityType::ReLu(ActivationReLu {})),
            }),
        ));
        layers.push(layer(&c2, &[&relu], conv(channels, channels, second, None)));
        layers.push(layer(&skip, &[&last, &c2], add()));
        last = skip;
    }

    layers.push(layer("features", &["stem", &last], add()));
    layers.push(layer(
        "detail",
        &["features"],
        conv(channels, pulse.bias.len(), pulse.head, Some(pulse.bias)),
    ));
    layers.push(layer("edges", &["input"], replicate_edges()));
    layers.push(layer("base", &["edges"], base(scale)));
    layers.push(layer("phases", &["base", "detail"], add()));
    layers.push(layer(
        "output",
        &["phases"],
        Layer::ReorganizeData(ReorganizeDataLayerParams {
            mode: ReorganizationType::PixelShuffle as i32,
            block_size: u64::from(scale),
        }),
    ));

    Model {
        specification_version: 5,
        r#type: Some(model::Type::NeuralNetwork(NeuralNetwork {
            layers,
            array_input_shape_mapping: NeuralNetworkMultiArrayShapeMapping::ExactArrayMapping
                as i32,
            image_input_shape_mapping: NeuralNetworkImageShapeMapping::Rank4ImageMapping as i32,
            ..Default::default()
        })),
        ..Default::default()
    }
}
