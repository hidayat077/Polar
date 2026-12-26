package dev.nxnative.android;

import android.content.Context;
import java.io.File;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;

/**
 * The Witcher 3: Wild Hunt (0100E67012924000, REDengine 3) performance preset.
 * Writes a replacement bin/config/platform/nx/rendering.ini into an app-private overlay directory
 * passed via DM_ROMFS_OVERLAY (after player mods so user mods still win), avoiding any .nup edit,
 * main binary rewrite, or shader rebuild.
 */
final class W3Perf {
    static final String TITLE_ID = "0100E67012924000";
    private static final String INI_REL = "bin/config/platform/nx/rendering.ini";

    private W3Perf() {}

    static boolean supported(String titleId) {
        return TITLE_ID.equalsIgnoreCase(titleId);
    }

    /** Writes the preset overlay and returns its root folder, or null on failure / mode <= 0. */
    static File writeOverlay(Context c, String titleId, int mode) {
        if (!supported(titleId) || mode <= 0) return null;
        if (mode > 3) mode = 3;
        File root = new File(c.getFilesDir(), "w3_perf/" + titleId.toUpperCase(java.util.Locale.ROOT));
        File out = new File(root, INI_REL);
        File parent = out.getParentFile();
        if (parent != null && !parent.exists() && !parent.mkdirs()) return null;
        try {
            byte[] bytes = renderingIni(mode).getBytes(StandardCharsets.UTF_8);
            Files.write(out.toPath(), bytes);
            return root;
        } catch (IOException e) {
            return null;
        }
    }

    /** Builds the CRLF rendering.ini matching the Switch 4.04b layout with tuned quality knobs. */
    static String renderingIni(int mode) {
        boolean bal = mode == 1;
        boolean perf = mode == 2;
        boolean ext = mode >= 3;

        String allowDof = bal ? "true" : "false";
        String allowBloom = bal ? "true" : "false";
        String allowAa = bal ? "true" : "false";
        String grassDensity = bal ? "450" : perf ? "200" : "0";
        String oceanTess = bal ? "4" : perf ? "2" : "1";
        String terrainErr = bal ? "3.5" : perf ? "5.0" : "8.0";
        String terrainErrFar = bal ? "8.0" : perf ? "12.0" : "16.0";
        String shadowInterval = bal ? "5" : perf ? "8" : "12";
        String maxCascades = bal ? "2" : "1";
        String spotShadow = ext ? "64" : "128";
        String cascadeSize = ext ? "256" : "512";
        String cubeShadow = ext ? "64" : "128";
        String maxTexSize = ext ? "512" : "1024";
        String texDownscale = bal ? "0" : "1";
        String taa = bal ? "true" : "false";
        String grassDist = bal ? "0.6" : perf ? "0.35" : "0.15";
        String foliageDist = bal ? "0.5" : perf ? "0.35" : "0.2";
        String foliageShadow = bal ? "32" : "0";
        String staticGrass = bal ? "0.25" : perf ? "0.1" : "0";
        String foliagePrepass = bal ? "true" : "false";
        String decalsDist = bal ? "40" : perf ? "20" : "10";
        String stripeDist = bal ? "60.0" : perf ? "35.0" : "20.0";
        String swarmDist = bal ? "200.0" : perf ? "100.0" : "50.0";
        String dimmerDist = bal ? "50.0" : perf ? "30.0" : "15.0";
        String maxParticles = bal ? "25000" : perf ? "15000" : "8000";

        StringBuilder sb = new StringBuilder(2048);
        sb.append("[Gameplay/EntityPool]\r\n");
        sb.append("SpawnedLimit=75\r\n");
        sb.append("\r\n");
        sb.append("[PostProcess]\r\n");
        sb.append("AllowBloom=").append(allowBloom).append("\r\n");
        sb.append("AllowShafts=false\r\n");
        sb.append("AllowAntialias=").append(allowAa).append("\r\n");
        sb.append("AllowMSAA=false\r\n");
        sb.append("AllowBlur=false\r\n");
        sb.append("AllowDOF=").append(allowDof).append("\r\n");
        sb.append("AllowVignette=false\r\n");
        sb.append("SharpenAmount=0\r\n");
        sb.append("AllowRain=false\r\n");
        sb.append("AllowSSAO=false\r\n");
        sb.append("SSAOSolution=3\r\n");
        sb.append("AllowMotionBlur=false\r\n");
        sb.append("AllowCutsceneDOF=").append(allowDof).append("\r\n");
        sb.append("AllowBillboards=false\r\n");
        sb.append("AllowSoftLight=false\r\n");
        sb.append("AllowFog=true\r\n");
        sb.append("AllowUnderwater=true\r\n");
        sb.append("AllowChromaticAberration=false\r\n");
        sb.append("\r\n");
        sb.append("[Viewport]\r\n");
        sb.append("VSync=true\r\n");
        sb.append("Resolution=\"1280x720\"\r\n");
        sb.append("\r\n");
        sb.append("[Rendering]\r\n");
        sb.append("ForcedRendererResolutionWidth = 1280\r\n");
        sb.append("ForcedRendererResolutionHeight = 720\r\n");
        if (perf) {
            sb.append("DynamicResolutionHMinWidth=720\r\n");
            sb.append("DynamicResolutionHMinHeight=404\r\n");
            sb.append("DynamicResolutionDMinWidth=768\r\n");
            sb.append("DynamicResolutionDMinHeight=432\r\n");
        } else if (ext) {
            sb.append("DynamicResolutionHMinWidth=640\r\n");
            sb.append("DynamicResolutionHMinHeight=360\r\n");
            sb.append("DynamicResolutionDMinWidth=640\r\n");
            sb.append("DynamicResolutionDMinHeight=360\r\n");
            sb.append("DRGameTargetFrameTimeInMs=28.0\r\n");
        }
        sb.append("GrassDensity=").append(grassDensity).append("\r\n");
        sb.append("GlobalOceanTesselationFactor=").append(oceanTess).append("\r\n");
        sb.append("TerrainScreenSpaceErrorThreshold=").append(terrainErr).append("\r\n");
        sb.append("TerrainScreenSpaceErrorThresholdFar=").append(terrainErrFar).append("\r\n");
        sb.append("TerrainErrorMetricMultiplier=30\r\n");
        sb.append("CascadeShadowUpdateInterval=").append(shadowInterval).append("\r\n");
        sb.append("MaxCascadeCount=").append(maxCascades).append("\r\n");
        sb.append("CascadeShadowFadeTreshold=2\r\n");
        sb.append("CascadeShadowQuality=0\r\n");
        sb.append("MaxSpotShadowSize=").append(spotShadow).append("\r\n");
        sb.append("CascadeShadowDistanceScale0=3\r\n");
        sb.append("CascadeShadowDistanceScale1=6\r\n");
        sb.append("CascadeShadowDistanceScale2=3\r\n");
        sb.append("CascadeShadowDistanceScale3=3\r\n");
        sb.append("CascadeShadowGradient0=0.02\r\n");
        sb.append("CascadeShadowGradient123=0.2\r\n");
        sb.append("CascadeShadowmapSize=").append(cascadeSize).append("\r\n");
        sb.append("LastCascadeStaticShadow = true\r\n");
        sb.append("MaxTerrainShadowAtlasCount=1\r\n");
        sb.append("MaxCubeShadowSize=").append(cubeShadow).append("\r\n");
        sb.append("MaxTextureAnizotropy=1\r\n");
        sb.append("MaxTextureSize=").append(maxTexSize).append("\r\n");
        sb.append("TextureDownscale=").append(texDownscale).append("\r\n");
        sb.append("AtlasTextureDownscale=").append(texDownscale).append("\r\n");
        sb.append("DetailTextureDownscale=").append(texDownscale).append("\r\n");
        sb.append("TextureMemoryBudget=80\r\n");
        sb.append("HairWorksLevel=0\r\n");
        sb.append("CommandBufferSizeKB=3072\r\n");
        sb.append("EnableTemporalAA=").append(taa).append("\r\n");
        sb.append("\r\n");
        sb.append("[WaterSimulation]\r\n");
        sb.append("UseAsyncComputeFFT=false\r\n");
        sb.append("UseComputeFFT=false\r\n");
        sb.append("UseAsyncComputeDynamicWater=false\r\n");
        sb.append("UseComputeDynamicWater=false\r\n");
        sb.append("\r\n");
        sb.append("[Rendering/SpeedTree]\r\n");
        sb.append("GrassDistanceScale=").append(grassDist).append("\r\n");
        sb.append("FoliageDistanceScale=").append(foliageDist).append("\r\n");
        sb.append("FoliageShadowDistanceScale=").append(foliageShadow).append("\r\n");
        sb.append("GrassSparsenessThreshold=12\r\n");
        sb.append("StaticGrassDensityScale=").append(staticGrass).append("\r\n");
        sb.append("FoliageUseDepthPrepass=").append(foliagePrepass).append("\r\n");
        sb.append("GrassRingSize=3145728\r\n");
        sb.append("\r\n");
        sb.append("[Grass/Density]\r\n");
        sb.append("DensityScale_flowers_anemone=").append(bal ? "0.4" : perf ? "0.2" : "0").append("\r\n");
        sb.append("DensityScale_heather_bush=").append(bal ? "0.4" : perf ? "0.2" : "0").append("\r\n");
        sb.append("DensityScale_shrub_forest_low=").append(bal ? "0.25" : perf ? "0.1" : "0").append("\r\n");
        sb.append("DensityScale_dry_high=").append(bal ? "0.35" : perf ? "0.15" : "0").append("\r\n");
        sb.append("DensityScale_artemisia=").append(bal ? "0.35" : perf ? "0.15" : "0").append("\r\n");
        sb.append("DensityScale_flowers_yellow_medium=").append(bal ? "0.35" : perf ? "0.15" : "0").append("\r\n");
        sb.append("DensityScale_flowers_white_little=").append(bal ? "0.25" : perf ? "0.1" : "0").append("\r\n");
        sb.append("DensityScale_red_papaver=").append(bal ? "0.25" : perf ? "0.1" : "0").append("\r\n");
        sb.append("\r\n");
        sb.append("[LevelOfDetail]\r\n");
        sb.append("DynamicDecalsHideDistance=").append(decalsDist).append("\r\n");
        sb.append("DecalsHideDistance=").append(decalsDist).append("\r\n");
        sb.append("StripeHideDistance=").append(stripeDist).append("\r\n");
        sb.append("SwarmHideDistance=").append(swarmDist).append("\r\n");
        sb.append("DimmerHideDistance=").append(dimmerDist).append("\r\n");
        sb.append("ProxyMeshLodBias=0\r\n");
        sb.append("ProxyMeshLodScaler=1\r\n");
        sb.append("DimmerMinimumStreamingDistance=50\r\n");
        sb.append("DimmerDistanceScaler=0.95\r\n");
        sb.append("DimmerMaxHideDistance=100\r\n");
        sb.append("\r\n");
        sb.append("[Budget]\r\n");
        sb.append("DecalBudget=").append(bal ? "75" : perf ? "50" : "25").append("\r\n");
        sb.append("MaxMeshTrianglesCount=6000000\r\n");
        sb.append("MaxMeshChunksCount=1500\r\n");
        sb.append("MaxEmittersCount=300\r\n");
        sb.append("MaxParticlesCount=").append(maxParticles).append("\r\n");
        sb.append("MaxParticleMeshChunksCount=150\r\n");
        sb.append("MaxParticleTriangleCount=8000\r\n");
        sb.append("VisibleObjectsBudget=2000\r\n");
        sb.append("\r\n");
        sb.append("[Engine]\r\n");
        sb.append("LimitFPS=0\r\n");
        return sb.toString();
    }
}
