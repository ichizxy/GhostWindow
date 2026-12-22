// 单个全屏三角形；D3D11 视口决定等比内容区。
struct Vertex {
    float4 position : SV_Position;
    float2 uv : TEXCOORD0;
};

Vertex vertex(uint id : SV_VertexID) {
    Vertex v;
    v.uv = float2((id << 1) & 2, id & 2);
    v.position = float4(v.uv * float2(2, -2) + float2(-1, 1), 0, 1);
    return v;
}

Texture2D source : register(t0);
SamplerState linearClamp : register(s0);

cbuffer Crop : register(b0) {
    float4 region;   // 左上、右下源像素边界
    float4 scale;    // xy: 纹理尺寸倒数，zw: 每源像素对应的客户区像素
    float4 outline;  // 编辑边界；全零时不绘制
};

float4 pixel(Vertex v) : SV_Target {
    float2 p = lerp(region.xy, region.zw, v.uv);
    // 寻址器只夹紧整张纹理。这里限制到选区首末像素中心，避免线性过滤混入外侧像素。
    float2 uv = clamp(p, region.xy + 0.5, region.zw - 0.5) * scale.xy;
    float3 rgb = source.Sample(linearClamp, uv).rgb;
    if (outline.z > 0) {
        float2 d = min(p - outline.xy, outline.zw - p) * scale.zw;
        float edge = min(d.x, d.y);
        if (edge < 0) rgb *= 0.48;
        else if (edge < 2) rgb = float3(0.24, 0.91, 1.0);
        else if (edge < 3) rgb *= 0.4;
    }
    return float4(rgb, 1.0);
}
