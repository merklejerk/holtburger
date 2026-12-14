/**
 * Shared raw-depth soft PCF + receiver-to-caster distance fade helper compiled once into any
 * outdoor shadow receiver fragment shader.
 *
 * Sampling raw linear orthographic depth (`sampler2DArray` with `NEAREST` filtering and
 * `COMPARE_MODE = NONE`) avoids dual-sampler driver hazards on ANGLE/D3D11/Metal while giving each
 * tap its exact world-space distance from the receiver back to the occluding caster:
 *   `casterDistanceMeters = (referenceDepth - occluderDepth) * lightDepthSpan`
 *
 * Weighting each tap's occlusion by its own caster-distance attenuation before averaging eliminates
 * dark halos on soft penumbra edges.
 */
export const WEBGL2_SHADOW_FILTER_GLSL = `
vec3 shadowFilterSafeNormal(vec3 normal) {
	float lengthSquared = dot(normal, normal);
	return lengthSquared > 0.0 ? normal * inversesqrt(lengthSquared) : vec3(0.0);
}

float evaluateSoftRawDepthShadowLayer(
	highp sampler2DArray depthArray,
	int layer,
	vec3 coordinate,
	float texelSize,
	float depthBias,
	float filterRadiusTexels,
	float lightDepthSpan,
	vec3 casterFade
) {
	if (
		coordinate.x <= 0.0 || coordinate.x >= 1.0
		|| coordinate.y <= 0.0 || coordinate.y >= 1.0
		|| coordinate.z <= 0.0 || coordinate.z >= 1.0
	) return 1.0;

	float referenceDepth = coordinate.z - depthBias;
	float layerCoord = float(layer);

	if (filterRadiusTexels <= 0.0) {
		float occluderDepth = texture(depthArray, vec3(coordinate.xy, layerCoord)).r;
		if (occluderDepth >= referenceDepth) return 1.0;
		float casterDistance = (referenceDepth - occluderDepth) * lightDepthSpan;
		float attenuation = mix(
			1.0,
			casterFade.z,
			smoothstep(casterFade.x, casterFade.y, casterDistance)
		);
		return 1.0 - attenuation;
	}

	// Radially symmetric 5-tap rotated tent kernel (1 center + 4 taps rotated ~22.4° off-axis).
	// Rotating off the texel grid avoids stair-stepping on both axis-aligned and 45° walls while
	// keeping receiver fragment bandwidth low across large outdoor scenes.
	vec2 offsets[5];
	offsets[0] = vec2(0.0, 0.0);
	offsets[1] = vec2(0.85, 0.35);
	offsets[2] = vec2(-0.85, -0.35);
	offsets[3] = vec2(-0.35, 0.85);
	offsets[4] = vec2(0.35, -0.85);

	float weights[5];
	weights[0] = 2.0;
	weights[1] = 1.0;
	weights[2] = 1.0;
	weights[3] = 1.0;
	weights[4] = 1.0;

	float radius = filterRadiusTexels * texelSize;
	float occlusion = 0.0;
	float totalWeight = 6.0;
	for (int index = 0; index < 5; index += 1) {
		vec2 sampleUv = clamp(coordinate.xy + offsets[index] * radius, vec2(0.0), vec2(1.0));
		float occluderDepth = texture(depthArray, vec3(sampleUv, layerCoord)).r;
		if (occluderDepth < referenceDepth) {
			float casterDistance = (referenceDepth - occluderDepth) * lightDepthSpan;
			float attenuation = mix(
				1.0,
				casterFade.z,
				smoothstep(casterFade.x, casterFade.y, casterDistance)
			);
			occlusion += weights[index] * attenuation;
		}
	}
	return 1.0 - (occlusion / totalWeight);
}
`;
