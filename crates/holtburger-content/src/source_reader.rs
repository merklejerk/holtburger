use std::collections::HashMap;
use std::sync::Arc;

use anyhow::Result;
use holtburger_dat::ResourceKey;
use holtburger_dat::file_type::{GfxObj, Scene, SetupModel};

use crate::ContentDecodeCache;
use crate::ContentRepository;

#[derive(Debug)]
pub(crate) struct ContentSourceReader<'a> {
    content: &'a ContentRepository,
    decode_cache: Option<&'a ContentDecodeCache>,
    scenes: HashMap<u32, Arc<Scene>>,
    setup_models: HashMap<u32, Arc<SetupModel>>,
    gfx_objs: HashMap<u32, Arc<GfxObj>>,
}

impl<'a> ContentSourceReader<'a> {
    pub(crate) fn new(content: &'a ContentRepository) -> Self {
        Self {
            content,
            decode_cache: None,
            scenes: HashMap::new(),
            setup_models: HashMap::new(),
            gfx_objs: HashMap::new(),
        }
    }

    pub(crate) fn with_decode_cache(
        content: &'a ContentRepository,
        decode_cache: &'a ContentDecodeCache,
    ) -> Self {
        Self {
            decode_cache: Some(decode_cache),
            ..Self::new(content)
        }
    }

    pub(crate) fn resource_exists(&self, namespace: &'static str, file_id: u32) -> bool {
        self.content
            .resource_metadata(ResourceKey::new(namespace, file_id))
            .is_some()
    }

    pub(crate) fn scene(&mut self, scene_id: u32) -> Result<Arc<Scene>> {
        if let Some(scene) = self.scenes.get(&scene_id) {
            return Ok(scene.clone());
        }

        let scene = match self.decode_cache {
            Some(cache) => cache.scene(self.content, scene_id)?,
            None => Arc::new(self.content.read_scene(scene_id)?),
        };
        self.scenes.insert(scene_id, scene.clone());
        Ok(scene)
    }

    pub(crate) fn setup_model(&mut self, setup_model_id: u32) -> Result<Arc<SetupModel>> {
        if let Some(setup_model) = self.setup_models.get(&setup_model_id) {
            return Ok(setup_model.clone());
        }

        let setup_model = match self.decode_cache {
            Some(cache) => cache.setup_model(self.content, setup_model_id)?,
            None => Arc::new(self.content.read_setup_model(setup_model_id)?),
        };
        self.setup_models
            .insert(setup_model_id, setup_model.clone());
        Ok(setup_model)
    }

    pub(crate) fn gfx_obj(&mut self, gfx_obj_id: u32) -> Result<Arc<GfxObj>> {
        if let Some(gfx_obj) = self.gfx_objs.get(&gfx_obj_id) {
            return Ok(gfx_obj.clone());
        }

        let gfx_obj = match self.decode_cache {
            Some(cache) => cache.gfx_obj(self.content, gfx_obj_id)?,
            None => Arc::new(self.content.read_gfx_obj(gfx_obj_id)?),
        };
        self.gfx_objs.insert(gfx_obj_id, gfx_obj.clone());
        Ok(gfx_obj)
    }
}
