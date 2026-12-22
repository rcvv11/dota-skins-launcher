//! A deterministic particle scene shared by CPU regressions and the opt-in GL test.

use super::*;

impl FxScene {
    pub(crate) fn test_scene() -> Self {
        let kv = Kv3::parse(
            r#"{
                m_nMaxParticles = 2
                m_flConstantLifespan = 2.0
                m_flConstantRadius = 4.0
                m_Emitters = [
                    { _class = "C_OP_InstantaneousEmitter" m_nParticlesToEmit = 2 }
                ]
                m_Renderers = [
                    { _class = "C_OP_RenderSprites" m_bAdditive = true }
                    { _class = "C_OP_RenderTrails" m_bIgnoreDT = true }
                    { _class = "C_OP_RenderRopes" m_bMod2X = true m_nMaxTesselation = 2 }
                    { _class = "C_OP_RenderDeferredLight" }
                ]
            }"#,
        )
        .unwrap();
        let mut scene = Self::default();
        scene.textures.push(FxTextureData {
            size: [1, 1],
            rgba: vec![255; 4],
            sheet: None,
            sequences: Vec::new(),
            repeat_v: false,
            max_mip_level: None,
        });
        let mut tex_map = HashMap::new();
        let mut sink = TextureAtlasSink {
            pak: None,
            textures: &mut scene.textures,
            tex_map: &mut tex_map,
        };
        let emitter = build_emitter(
            &kv,
            &CpBank::default(),
            &EffectSpec {
                particle: "particles/test.vpcf".into(),
                item_model: None,
                cp_overrides: Vec::new(),
                gem_rgb: None,
                anchor_slot: None,
            },
            &ModelRig::default(),
            None,
            &mut sink,
        )
        .unwrap();
        scene.emitters.push(emitter);
        scene.step(0.025);
        assert_eq!(scene.particle_count(), 2);
        for (i, p) in scene.emitters[0].particles.iter_mut().enumerate() {
            // The sprites sit outside the test mesh so their pixels can be sampled separately.
            p.pos = [i as f32 * 1.2 - 0.6, 0.0, -0.2];
            p.prev_pos = [p.pos[0], -0.25, -0.2];
            p.trail_len = 1.0;
        }
        scene
    }

    pub(crate) fn test_batches(&mut self, out: &mut Vec<FxBatch>) {
        self.build_batches_into(
            [0., 0., 2.],
            [1., 0., 0.],
            [0., 1., 0.],
            [0., 0., -1.],
            1.0,
            out,
        );
    }
}

#[test]
fn all_renderers_produce_valid_batches_again_after_buffer_reuse() {
    let mut scene = FxScene::test_scene();
    let mut batches = Vec::new();
    let mut lights = Vec::new();
    for _ in 0..2 {
        scene.test_batches(&mut batches);
        scene.build_lights_into(&mut lights);
        assert_eq!(lights.len(), 2);
        assert_eq!(batches.len(), 3);
        for (batch, (blend, vertices)) in batches.iter().zip([
            (BlendMode::Mod2X, 6), // rope with one midpoint
            (BlendMode::Alpha, 8), // two trails
            (BlendMode::Add, 8),   // two sprites
        ]) {
            assert_eq!(batch.blend, blend);
            assert_eq!(batch.vertices.len(), vertices * FX_VERTEX_FLOATS);
            assert!(batch.vertices.iter().all(|v| v.is_finite()));
            assert_eq!(batch.indices.len(), 12);
            assert!(batch.indices.iter().all(|&i| (i as usize) < vertices));
        }
    }
    scene.emitters[0].particles.clear();
    scene.test_batches(&mut batches);
    scene.build_lights_into(&mut lights);
    assert!(batches.is_empty() && lights.is_empty());
}
