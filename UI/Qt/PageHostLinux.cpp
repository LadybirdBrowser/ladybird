/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// clang-format off
#include <vulkan/vulkan.h>
// clang-format on

#include <AK/AnyOf.h>
#include <AK/Math.h>
#include <AK/NeverDestroyed.h>
#include <AK/Optional.h>
#include <AK/Vector.h>
#include <AK/kmalloc.h>
#include <LibGfx/SharedImageBuffer.h>
#include <LibGfx/VulkanContext.h>
#include <LibGfx/VulkanImage.h>
#include <LibWebView/Application.h>
#include <UI/Qt/BackingStoreRelease.h>
#include <UI/Qt/NativeWindowContainer.h>
#include <UI/Qt/PageHost.h>
#include <UI/Qt/VulkanWindowGeometry.h>
#include <UI/Qt/WebContentView.h>
#ifdef LADYBIRD_HAS_WAYLAND_GPU_QUERY
#    include <UI/Qt/WaylandGpu.h>
#    include <UI/Qt/WaylandPageSurface.h>
#endif

#include <QByteArrayList>
#include <QEvent>
#include <QGuiApplication>
#include <QRegion>
#include <QTimer>
#include <QVersionNumber>
#include <QVulkanInstance>
#include <QVulkanWindow>
#include <QWidget>
#include <fcntl.h>
#include <libdrm/drm_fourcc.h>
#include <sys/stat.h>
#include <sys/sysmacros.h>
#include <unistd.h>

namespace Ladybird {

static QByteArrayList vulkan_dmabuf_device_extensions()
{
    return {
        "VK_KHR_external_memory",
        "VK_KHR_external_memory_fd",
        "VK_EXT_external_memory_dma_buf",
        "VK_EXT_image_drm_format_modifier",
        "VK_KHR_image_format_list",
    };
}

static QVulkanInstance* vulkan_instance()
{
    static QVulkanInstance* instance = []() -> QVulkanInstance* {
        auto* instance = new QVulkanInstance;
        auto supported_version = instance->supportedApiVersion();
        if (supported_version >= QVersionNumber(1, 4))
            instance->setApiVersion(QVersionNumber(1, 4));
        else if (supported_version >= QVersionNumber(1, 3))
            instance->setApiVersion(QVersionNumber(1, 3));
        else if (supported_version >= QVersionNumber(1, 2))
            instance->setApiVersion(QVersionNumber(1, 2));
        else if (supported_version >= QVersionNumber(1, 1))
            instance->setApiVersion(QVersionNumber(1, 1));
        else
            instance->setApiVersion(QVersionNumber(1, 0));

        if (!instance->create()) {
            delete instance;
            return nullptr;
        }
        return instance;
    }();
    return instance;
}

struct PresentationGpu {
    int physical_device_index { 0 };
    Optional<Gfx::DrmRenderNode> render_node;
    Gfx::GpuDeviceIdentity identity;
    // The layouts the window system can import frames in, or empty if it does not say.
    Vector<u64> drm_format_modifiers;
};

struct PresentationDrmDevice {
    dev_t device { 0 };
    Vector<u64> drm_format_modifiers;
};

static bool device_has_extension(VkPhysicalDevice physical_device, char const* extension_name)
{
    u32 extension_count = 0;
    vkEnumerateDeviceExtensionProperties(physical_device, nullptr, &extension_count, nullptr);
    Vector<VkExtensionProperties> extensions;
    extensions.resize(extension_count);
    vkEnumerateDeviceExtensionProperties(physical_device, nullptr, &extension_count, extensions.data());
    return any_of(extensions, [&](auto const& extension) {
        return strcmp(extension.extensionName, extension_name) == 0;
    });
}

// The DRM device that the window system presents on. When it does not say, as on X11, LADYBIRD_RENDER_DEVICE can name
// one. A device that the window system does not present on would have to copy every frame over to it, which not
// every driver can do, so the window system's own answer always wins.
static Optional<PresentationDrmDevice> presentation_drm_device()
{
#ifdef LADYBIRD_HAS_WAYLAND_GPU_QUERY
    if (auto device = wayland_compositor_main_device(); device.has_value())
        return PresentationDrmDevice { .device = device->device, .drm_format_modifiers = move(device->xrgb8888_modifiers) };
#endif
    if (auto const* path = getenv("LADYBIRD_RENDER_DEVICE"); path && *path) {
        struct stat device_stat;
        if (stat(path, &device_stat) < 0 || !S_ISCHR(device_stat.st_mode)) {
            warnln("LADYBIRD_RENDER_DEVICE does not name a device: {}", path);
            return {};
        }
        return PresentationDrmDevice { .device = device_stat.st_rdev, .drm_format_modifiers = {} };
    }
    return {};
}

// The GPU that the window system presents on. Painting there too spares each frame a copy from one GPU to another, and
// a hybrid laptop its discrete GPU's power while that GPU has nothing else to do.
static Optional<PresentationGpu> const& presentation_gpu()
{
    static NeverDestroyed<Optional<PresentationGpu>> presentation_gpu = []() -> Optional<PresentationGpu> {
        auto main_device = presentation_drm_device();
        if (!main_device.has_value())
            return {};

        auto* instance = vulkan_instance();
        if (!instance || instance->apiVersion() < QVersionNumber(1, 1))
            return {};

        u32 physical_device_count = 0;
        vkEnumeratePhysicalDevices(instance->vkInstance(), &physical_device_count, nullptr);
        Vector<VkPhysicalDevice> physical_devices;
        physical_devices.resize(physical_device_count);
        vkEnumeratePhysicalDevices(instance->vkInstance(), &physical_device_count, physical_devices.data());

        for (size_t i = 0; i < physical_devices.size(); ++i) {
            auto* physical_device = physical_devices[i];
            if (!device_has_extension(physical_device, VK_EXT_PHYSICAL_DEVICE_DRM_EXTENSION_NAME))
                continue;

            VkPhysicalDeviceDrmPropertiesEXT drm_properties {};
            drm_properties.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DRM_PROPERTIES_EXT;
            VkPhysicalDeviceProperties2 properties {};
            properties.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2;
            properties.pNext = &drm_properties;
            vkGetPhysicalDeviceProperties2(physical_device, &properties);

            // The device may be named by either of its nodes.
            auto is_primary_node = drm_properties.hasPrimary && makedev(drm_properties.primaryMajor, drm_properties.primaryMinor) == main_device->device;
            auto is_render_node = drm_properties.hasRender && makedev(drm_properties.renderMajor, drm_properties.renderMinor) == main_device->device;
            if (is_primary_node || is_render_node) {
                Optional<Gfx::DrmRenderNode> render_node;
                if (drm_properties.hasRender)
                    render_node = Gfx::DrmRenderNode { static_cast<u32>(drm_properties.renderMajor), static_cast<u32>(drm_properties.renderMinor) };
                return PresentationGpu {
                    .physical_device_index = static_cast<int>(i),
                    .render_node = render_node,
                    .identity = Gfx::gpu_device_identity_of(physical_device),
                    .drm_format_modifiers = main_device->drm_format_modifiers,
                };
            }
        }
        return {};
    }();
    return presentation_gpu.get();
}

Optional<Gfx::GpuDeviceIdentity> PageHost::presentation_gpu_device()
{
    if (auto const& gpu = presentation_gpu(); gpu.has_value())
        return gpu->identity;
    return {};
}

Optional<Gfx::DrmRenderNode> PageHost::presentation_render_node()
{
    if (auto const& gpu = presentation_gpu(); gpu.has_value())
        return gpu->render_node;
    return {};
}

Vector<u64> PageHost::presentation_drm_format_modifiers()
{
    if (auto const& gpu = presentation_gpu(); gpu.has_value())
        return gpu->drm_format_modifiers;
    return {};
}

#include <WebContentViewLinuxFragShader.h>
#include <WebContentViewLinuxVertShader.h>

static VkFormat vk_format_from_drm_format(u32 drm_format)
{
    switch (drm_format) {
    case DRM_FORMAT_ARGB8888:
        return VK_FORMAT_B8G8R8A8_UNORM;
    default:
        return VK_FORMAT_UNDEFINED;
    }
}

struct PageHost::VulkanRenderer {
    struct DmaBufIdentity {
        u64 device { 0 };
        u64 inode { 0 };
        Gfx::IntSize size;
        u32 drm_format { 0 };
        size_t pitch { 0 };
        u64 modifier { 0 };

        bool operator==(DmaBufIdentity const&) const = default;
    };

    struct ImportedTexture : public RefCounted<ImportedTexture> {
        VkDevice device { VK_NULL_HANDLE };
        VkDescriptorPool descriptor_pool { VK_NULL_HANDLE };
        DmaBufIdentity dmabuf_identity;
        VkImage image { VK_NULL_HANDLE };
        VkDeviceMemory memory { VK_NULL_HANDLE };
        VkImageView image_view { VK_NULL_HANDLE };
        VkDescriptorSet descriptor_set { VK_NULL_HANDLE };
        Gfx::IntSize size;

        ~ImportedTexture()
        {
            if (descriptor_set != VK_NULL_HANDLE)
                vkFreeDescriptorSets(device, descriptor_pool, 1, &descriptor_set);
            if (image_view != VK_NULL_HANDLE)
                vkDestroyImageView(device, image_view, nullptr);
            if (image != VK_NULL_HANDLE)
                vkDestroyImage(device, image, nullptr);
            if (memory != VK_NULL_HANDLE)
                vkFreeMemory(device, memory, nullptr);
        }
    };

    struct PushConstants {
        float target_size[2];
        float content_size[2];
        float source_size[2];
    };

    ~VulkanRenderer()
    {
        release();
    }

    void release_imported_textures()
    {
        for (auto& texture : imported_textures)
            texture = nullptr;
        next_imported_texture_slot = 0;
        textures_sampled_by_latest_frame_of_swap_chain_images.clear();
    }

    void release_pipeline()
    {
        if (pipeline != VK_NULL_HANDLE) {
            vkDestroyPipeline(device, pipeline, nullptr);
            pipeline = VK_NULL_HANDLE;
        }
        render_pass = VK_NULL_HANDLE;
    }

    void release()
    {
        if (device != VK_NULL_HANDLE)
            vkDeviceWaitIdle(device);

        release_imported_textures();
        release_pipeline();

        if (descriptor_pool != VK_NULL_HANDLE) {
            vkDestroyDescriptorPool(device, descriptor_pool, nullptr);
            descriptor_pool = VK_NULL_HANDLE;
        }
        if (pipeline_layout != VK_NULL_HANDLE) {
            vkDestroyPipelineLayout(device, pipeline_layout, nullptr);
            pipeline_layout = VK_NULL_HANDLE;
        }
        if (descriptor_set_layout != VK_NULL_HANDLE) {
            vkDestroyDescriptorSetLayout(device, descriptor_set_layout, nullptr);
            descriptor_set_layout = VK_NULL_HANDLE;
        }
        if (sampler != VK_NULL_HANDLE) {
            vkDestroySampler(device, sampler, nullptr);
            sampler = VK_NULL_HANDLE;
        }

        get_memory_fd_properties = nullptr;
        physical_device = VK_NULL_HANDLE;
        device = VK_NULL_HANDLE;
    }

    bool prepare(QVulkanWindow& window)
    {
        auto new_device = window.device();
        auto new_physical_device = window.physicalDevice();
        auto new_render_pass = window.defaultRenderPass();

        if (new_device == VK_NULL_HANDLE || new_physical_device == VK_NULL_HANDLE || new_render_pass == VK_NULL_HANDLE)
            return false;

        if (device != new_device || physical_device != new_physical_device) {
            release();
            device = new_device;
            physical_device = new_physical_device;
            get_memory_fd_properties = reinterpret_cast<PFN_vkGetMemoryFdPropertiesKHR>(vkGetDeviceProcAddr(device, "vkGetMemoryFdPropertiesKHR"));
            if (!get_memory_fd_properties)
                return false;
        }

        if (!ensure_sampler() || !ensure_descriptor_set_layout() || !ensure_pipeline_layout() || !ensure_descriptor_pool())
            return false;

        if (render_pass != new_render_pass) {
            release_pipeline();
            render_pass = new_render_pass;
        }

        return ensure_pipeline();
    }

    bool ensure_sampler()
    {
        if (sampler != VK_NULL_HANDLE)
            return true;

        VkSamplerCreateInfo sampler_info {
            .sType = VK_STRUCTURE_TYPE_SAMPLER_CREATE_INFO,
            .pNext = nullptr,
            .flags = 0,
            .magFilter = VK_FILTER_NEAREST,
            .minFilter = VK_FILTER_NEAREST,
            .mipmapMode = VK_SAMPLER_MIPMAP_MODE_NEAREST,
            .addressModeU = VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE,
            .addressModeV = VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE,
            .addressModeW = VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE,
            .mipLodBias = 0.0f,
            .anisotropyEnable = VK_FALSE,
            .maxAnisotropy = 1.0f,
            .compareEnable = VK_FALSE,
            .compareOp = VK_COMPARE_OP_ALWAYS,
            .minLod = 0.0f,
            .maxLod = 0.0f,
            .borderColor = VK_BORDER_COLOR_FLOAT_TRANSPARENT_BLACK,
            .unnormalizedCoordinates = VK_FALSE,
        };
        return vkCreateSampler(device, &sampler_info, nullptr, &sampler) == VK_SUCCESS;
    }

    bool ensure_descriptor_set_layout()
    {
        if (descriptor_set_layout != VK_NULL_HANDLE)
            return true;

        VkDescriptorSetLayoutBinding binding {
            .binding = 0,
            .descriptorType = VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER,
            .descriptorCount = 1,
            .stageFlags = VK_SHADER_STAGE_FRAGMENT_BIT,
            .pImmutableSamplers = nullptr,
        };
        VkDescriptorSetLayoutCreateInfo layout_info {
            .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO,
            .pNext = nullptr,
            .flags = 0,
            .bindingCount = 1,
            .pBindings = &binding,
        };
        return vkCreateDescriptorSetLayout(device, &layout_info, nullptr, &descriptor_set_layout) == VK_SUCCESS;
    }

    bool ensure_pipeline_layout()
    {
        if (pipeline_layout != VK_NULL_HANDLE)
            return true;

        VkPushConstantRange push_constant_range {
            .stageFlags = VK_SHADER_STAGE_VERTEX_BIT,
            .offset = 0,
            .size = sizeof(PushConstants),
        };
        VkPipelineLayoutCreateInfo pipeline_layout_info {
            .sType = VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
            .pNext = nullptr,
            .flags = 0,
            .setLayoutCount = 1,
            .pSetLayouts = &descriptor_set_layout,
            .pushConstantRangeCount = 1,
            .pPushConstantRanges = &push_constant_range,
        };
        return vkCreatePipelineLayout(device, &pipeline_layout_info, nullptr, &pipeline_layout) == VK_SUCCESS;
    }

    bool ensure_descriptor_pool()
    {
        if (descriptor_pool != VK_NULL_HANDLE)
            return true;

        VkDescriptorPoolSize pool_size {
            .type = VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER,
            .descriptorCount = 8,
        };
        VkDescriptorPoolCreateInfo pool_info {
            .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO,
            .pNext = nullptr,
            .flags = VK_DESCRIPTOR_POOL_CREATE_FREE_DESCRIPTOR_SET_BIT,
            .maxSets = 8,
            .poolSizeCount = 1,
            .pPoolSizes = &pool_size,
        };
        return vkCreateDescriptorPool(device, &pool_info, nullptr, &descriptor_pool) == VK_SUCCESS;
    }

    VkShaderModule create_shader_module(u32 const* code, size_t code_size)
    {
        VkShaderModuleCreateInfo shader_module_info {
            .sType = VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO,
            .pNext = nullptr,
            .flags = 0,
            .codeSize = code_size,
            .pCode = code,
        };

        VkShaderModule shader_module { VK_NULL_HANDLE };
        if (vkCreateShaderModule(device, &shader_module_info, nullptr, &shader_module) != VK_SUCCESS)
            return VK_NULL_HANDLE;
        return shader_module;
    }

    bool ensure_pipeline()
    {
        if (pipeline != VK_NULL_HANDLE)
            return true;

        auto vertex_shader = create_shader_module(webcontent_vert_shader_spv, sizeof(webcontent_vert_shader_spv));
        auto fragment_shader = create_shader_module(webcontent_frag_shader_spv, sizeof(webcontent_frag_shader_spv));
        if (vertex_shader == VK_NULL_HANDLE || fragment_shader == VK_NULL_HANDLE) {
            if (vertex_shader != VK_NULL_HANDLE)
                vkDestroyShaderModule(device, vertex_shader, nullptr);
            if (fragment_shader != VK_NULL_HANDLE)
                vkDestroyShaderModule(device, fragment_shader, nullptr);
            return false;
        }

        VkPipelineShaderStageCreateInfo shader_stages[] {
            {
                .sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
                .pNext = nullptr,
                .flags = 0,
                .stage = VK_SHADER_STAGE_VERTEX_BIT,
                .module = vertex_shader,
                .pName = "main",
                .pSpecializationInfo = nullptr,
            },
            {
                .sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
                .pNext = nullptr,
                .flags = 0,
                .stage = VK_SHADER_STAGE_FRAGMENT_BIT,
                .module = fragment_shader,
                .pName = "main",
                .pSpecializationInfo = nullptr,
            },
        };

        VkPipelineVertexInputStateCreateInfo vertex_input {
            .sType = VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO,
            .pNext = nullptr,
            .flags = 0,
            .vertexBindingDescriptionCount = 0,
            .pVertexBindingDescriptions = nullptr,
            .vertexAttributeDescriptionCount = 0,
            .pVertexAttributeDescriptions = nullptr,
        };
        VkPipelineInputAssemblyStateCreateInfo input_assembly {
            .sType = VK_STRUCTURE_TYPE_PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO,
            .pNext = nullptr,
            .flags = 0,
            .topology = VK_PRIMITIVE_TOPOLOGY_TRIANGLE_STRIP,
            .primitiveRestartEnable = VK_FALSE,
        };
        VkPipelineViewportStateCreateInfo viewport_state {
            .sType = VK_STRUCTURE_TYPE_PIPELINE_VIEWPORT_STATE_CREATE_INFO,
            .pNext = nullptr,
            .flags = 0,
            .viewportCount = 1,
            .pViewports = nullptr,
            .scissorCount = 1,
            .pScissors = nullptr,
        };
        VkPipelineRasterizationStateCreateInfo rasterization_state {
            .sType = VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_STATE_CREATE_INFO,
            .pNext = nullptr,
            .flags = 0,
            .depthClampEnable = VK_FALSE,
            .rasterizerDiscardEnable = VK_FALSE,
            .polygonMode = VK_POLYGON_MODE_FILL,
            .cullMode = VK_CULL_MODE_NONE,
            .frontFace = VK_FRONT_FACE_COUNTER_CLOCKWISE,
            .depthBiasEnable = VK_FALSE,
            .depthBiasConstantFactor = 0.0f,
            .depthBiasClamp = 0.0f,
            .depthBiasSlopeFactor = 0.0f,
            .lineWidth = 1.0f,
        };
        VkPipelineMultisampleStateCreateInfo multisample_state {
            .sType = VK_STRUCTURE_TYPE_PIPELINE_MULTISAMPLE_STATE_CREATE_INFO,
            .pNext = nullptr,
            .flags = 0,
            .rasterizationSamples = VK_SAMPLE_COUNT_1_BIT,
            .sampleShadingEnable = VK_FALSE,
            .minSampleShading = 1.0f,
            .pSampleMask = nullptr,
            .alphaToCoverageEnable = VK_FALSE,
            .alphaToOneEnable = VK_FALSE,
        };
        VkPipelineColorBlendAttachmentState color_blend_attachment {
            .blendEnable = VK_FALSE,
            .srcColorBlendFactor = VK_BLEND_FACTOR_ONE,
            .dstColorBlendFactor = VK_BLEND_FACTOR_ZERO,
            .colorBlendOp = VK_BLEND_OP_ADD,
            .srcAlphaBlendFactor = VK_BLEND_FACTOR_ONE,
            .dstAlphaBlendFactor = VK_BLEND_FACTOR_ZERO,
            .alphaBlendOp = VK_BLEND_OP_ADD,
            .colorWriteMask = VK_COLOR_COMPONENT_R_BIT | VK_COLOR_COMPONENT_G_BIT | VK_COLOR_COMPONENT_B_BIT | VK_COLOR_COMPONENT_A_BIT,
        };
        VkPipelineColorBlendStateCreateInfo color_blend_state {
            .sType = VK_STRUCTURE_TYPE_PIPELINE_COLOR_BLEND_STATE_CREATE_INFO,
            .pNext = nullptr,
            .flags = 0,
            .logicOpEnable = VK_FALSE,
            .logicOp = VK_LOGIC_OP_COPY,
            .attachmentCount = 1,
            .pAttachments = &color_blend_attachment,
            .blendConstants = { 0.0f, 0.0f, 0.0f, 0.0f },
        };
        VkDynamicState dynamic_states[] {
            VK_DYNAMIC_STATE_VIEWPORT,
            VK_DYNAMIC_STATE_SCISSOR,
        };
        VkPipelineDynamicStateCreateInfo dynamic_state {
            .sType = VK_STRUCTURE_TYPE_PIPELINE_DYNAMIC_STATE_CREATE_INFO,
            .pNext = nullptr,
            .flags = 0,
            .dynamicStateCount = 2,
            .pDynamicStates = dynamic_states,
        };
        VkPipelineDepthStencilStateCreateInfo depth_stencil_state {
            .sType = VK_STRUCTURE_TYPE_PIPELINE_DEPTH_STENCIL_STATE_CREATE_INFO,
            .pNext = nullptr,
            .flags = 0,
            .depthTestEnable = VK_FALSE,
            .depthWriteEnable = VK_FALSE,
            .depthCompareOp = VK_COMPARE_OP_ALWAYS,
            .depthBoundsTestEnable = VK_FALSE,
            .stencilTestEnable = VK_FALSE,
            .front = {},
            .back = {},
            .minDepthBounds = 0.0f,
            .maxDepthBounds = 1.0f,
        };
        VkGraphicsPipelineCreateInfo pipeline_info {
            .sType = VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO,
            .pNext = nullptr,
            .flags = 0,
            .stageCount = 2,
            .pStages = shader_stages,
            .pVertexInputState = &vertex_input,
            .pInputAssemblyState = &input_assembly,
            .pTessellationState = nullptr,
            .pViewportState = &viewport_state,
            .pRasterizationState = &rasterization_state,
            .pMultisampleState = &multisample_state,
            .pDepthStencilState = &depth_stencil_state,
            .pColorBlendState = &color_blend_state,
            .pDynamicState = &dynamic_state,
            .layout = pipeline_layout,
            .renderPass = render_pass,
            .subpass = 0,
            .basePipelineHandle = VK_NULL_HANDLE,
            .basePipelineIndex = -1,
        };

        auto result = vkCreateGraphicsPipelines(device, VK_NULL_HANDLE, 1, &pipeline_info, nullptr, &pipeline);
        vkDestroyShaderModule(device, vertex_shader, nullptr);
        vkDestroyShaderModule(device, fragment_shader, nullptr);
        return result == VK_SUCCESS;
    }

    static Optional<DmaBufIdentity> dmabuf_identity_for(Gfx::LinuxDmaBufHandle const& dmabuf)
    {
        if (dmabuf.objects.size() != 1 || dmabuf.planes.size() != 1 || dmabuf.planes.first().offset != 0)
            return {};

        struct stat statbuf {};
        if (fstat(dmabuf.objects.first().fd(), &statbuf) < 0)
            return {};

        return DmaBufIdentity {
            .device = static_cast<u64>(statbuf.st_dev),
            .inode = static_cast<u64>(statbuf.st_ino),
            .size = dmabuf.size,
            .drm_format = dmabuf.drm_format,
            .pitch = dmabuf.planes.first().pitch,
            .modifier = dmabuf.modifier,
        };
    }

    RefPtr<ImportedTexture> imported_texture_for(Gfx::SharedImageBuffer const& shared_image_buffer)
    {
        auto const* dmabuf = shared_image_buffer.linux_dmabuf_handle();
        if (!dmabuf)
            return nullptr;

        auto dmabuf_identity = dmabuf_identity_for(*dmabuf);
        if (!dmabuf_identity.has_value())
            return nullptr;

        for (auto& imported_texture : imported_textures) {
            if (imported_texture && imported_texture->dmabuf_identity == *dmabuf_identity)
                return imported_texture;
        }

        auto imported_texture = import_texture(*dmabuf, *dmabuf_identity);
        if (!imported_texture)
            return nullptr;

        auto slot = next_imported_texture_slot;
        imported_textures[slot] = AK::move(imported_texture);
        next_imported_texture_slot = (next_imported_texture_slot + 1) % imported_texture_slot_count;
        return imported_textures[slot];
    }

    bool can_render(Gfx::SharedImageBuffer const& shared_image_buffer)
    {
        return !imported_texture_for(shared_image_buffer).is_null();
    }

    // Whether the device can never import frames like this one, as opposed to failing to now.
    bool cannot_import_frames_like(Gfx::SharedImageBuffer const& shared_image_buffer) const
    {
        auto const* dmabuf = shared_image_buffer.linux_dmabuf_handle();
        if (!dmabuf)
            return false;
        auto vk_format = vk_format_from_drm_format(dmabuf->drm_format);
        return vk_format == VK_FORMAT_UNDEFINED || !Gfx::can_import_dmabuf_image(physical_device, vk_format, dmabuf->modifier, VK_IMAGE_USAGE_SAMPLED_BIT);
    }

    RefPtr<ImportedTexture> import_texture(Gfx::LinuxDmaBufHandle const& dmabuf, DmaBufIdentity const& dmabuf_identity)
    {
        auto vk_format = vk_format_from_drm_format(dmabuf.drm_format);
        if (vk_format == VK_FORMAT_UNDEFINED)
            return {};
        auto imported = Gfx::import_linux_dmabuf_image(physical_device, device, get_memory_fd_properties, dmabuf, vk_format, VK_IMAGE_USAGE_SAMPLED_BIT);
        if (imported.is_error())
            return {};
        auto image = imported.value().image;
        auto memory = imported.value().memory;

        VkImageViewCreateInfo image_view_info {
            .sType = VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO,
            .pNext = nullptr,
            .flags = 0,
            .image = image,
            .viewType = VK_IMAGE_VIEW_TYPE_2D,
            .format = vk_format,
            .components = {
                .r = VK_COMPONENT_SWIZZLE_IDENTITY,
                .g = VK_COMPONENT_SWIZZLE_IDENTITY,
                .b = VK_COMPONENT_SWIZZLE_IDENTITY,
                .a = VK_COMPONENT_SWIZZLE_IDENTITY,
            },
            .subresourceRange = {
                .aspectMask = VK_IMAGE_ASPECT_COLOR_BIT,
                .baseMipLevel = 0,
                .levelCount = 1,
                .baseArrayLayer = 0,
                .layerCount = 1,
            },
        };
        VkImageView image_view { VK_NULL_HANDLE };
        if (vkCreateImageView(device, &image_view_info, nullptr, &image_view) != VK_SUCCESS) {
            vkFreeMemory(device, memory, nullptr);
            vkDestroyImage(device, image, nullptr);
            return {};
        }

        VkDescriptorSet descriptor_set { VK_NULL_HANDLE };
        VkDescriptorSetAllocateInfo descriptor_set_allocate_info {
            .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO,
            .pNext = nullptr,
            .descriptorPool = descriptor_pool,
            .descriptorSetCount = 1,
            .pSetLayouts = &descriptor_set_layout,
        };
        if (vkAllocateDescriptorSets(device, &descriptor_set_allocate_info, &descriptor_set) != VK_SUCCESS) {
            vkDestroyImageView(device, image_view, nullptr);
            vkFreeMemory(device, memory, nullptr);
            vkDestroyImage(device, image, nullptr);
            return {};
        }

        VkDescriptorImageInfo descriptor_image_info {
            .sampler = sampler,
            .imageView = image_view,
            .imageLayout = VK_IMAGE_LAYOUT_GENERAL,
        };
        VkWriteDescriptorSet descriptor_write {
            .sType = VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET,
            .pNext = nullptr,
            .dstSet = descriptor_set,
            .dstBinding = 0,
            .dstArrayElement = 0,
            .descriptorCount = 1,
            .descriptorType = VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER,
            .pImageInfo = &descriptor_image_info,
            .pBufferInfo = nullptr,
            .pTexelBufferView = nullptr,
        };
        vkUpdateDescriptorSets(device, 1, &descriptor_write, 0, nullptr);

        auto imported_texture = make_ref_counted<ImportedTexture>();
        imported_texture->device = device;
        imported_texture->descriptor_pool = descriptor_pool;
        imported_texture->dmabuf_identity = dmabuf_identity;
        imported_texture->image = image;
        imported_texture->memory = memory;
        imported_texture->image_view = image_view;
        imported_texture->descriptor_set = descriptor_set;
        imported_texture->size = dmabuf.size;
        return imported_texture;
    }

    bool render(VkCommandBuffer command_buffer, size_t swap_chain_image_index, Gfx::SharedImageBuffer const& shared_image_buffer, Gfx::IntSize bitmap_size, QSize target_size, QSize target_size_in_view_pixels, bool scale_to_fit)
    {
        auto imported_texture = imported_texture_for(shared_image_buffer);
        if (!imported_texture)
            return false;

        if (command_buffer == VK_NULL_HANDLE)
            return false;

        Gfx::IntSize view_size { target_size_in_view_pixels.width(), target_size_in_view_pixels.height() };
        auto content_limit = scale_to_fit ? imported_texture->size : view_size;
        auto content_width = min(bitmap_size.width(), content_limit.width());
        auto content_height = min(bitmap_size.height(), content_limit.height());
        if (content_width <= 0 || content_height <= 0)
            return false;

        Gfx::IntRect viewport_rect { 0, 0, target_size.width(), target_size.height() };
        if (scale_to_fit)
            viewport_rect = WebContentView::rect_fitting_frame({ content_width, content_height }, viewport_rect.size());
        auto quad_target_size = scale_to_fit ? Gfx::IntSize { content_width, content_height } : view_size;

        PushConstants push_constants {
            { static_cast<float>(quad_target_size.width()), static_cast<float>(quad_target_size.height()) },
            { static_cast<float>(content_width), static_cast<float>(content_height) },
            { static_cast<float>(imported_texture->size.width()), static_cast<float>(imported_texture->size.height()) },
        };

        VkViewport viewport {
            .x = static_cast<float>(viewport_rect.x()),
            .y = static_cast<float>(viewport_rect.y()),
            .width = static_cast<float>(viewport_rect.width()),
            .height = static_cast<float>(viewport_rect.height()),
            .minDepth = 0.0f,
            .maxDepth = 1.0f,
        };
        VkRect2D scissor {
            .offset = { 0, 0 },
            .extent = { static_cast<u32>(target_size.width()), static_cast<u32>(target_size.height()) },
        };

        vkCmdBindPipeline(command_buffer, VK_PIPELINE_BIND_POINT_GRAPHICS, pipeline);
        vkCmdSetViewport(command_buffer, 0, 1, &viewport);
        vkCmdSetScissor(command_buffer, 0, 1, &scissor);
        vkCmdBindDescriptorSets(command_buffer, VK_PIPELINE_BIND_POINT_GRAPHICS, pipeline_layout, 0, 1, &imported_texture->descriptor_set, 0, nullptr);
        vkCmdPushConstants(command_buffer, pipeline_layout, VK_SHADER_STAGE_VERTEX_BIT, 0, sizeof(push_constants), &push_constants);
        vkCmdDraw(command_buffer, 4, 1, 0, 0);
        if (textures_sampled_by_latest_frame_of_swap_chain_images.size() <= swap_chain_image_index)
            textures_sampled_by_latest_frame_of_swap_chain_images.resize(swap_chain_image_index + 1);
        textures_sampled_by_latest_frame_of_swap_chain_images[swap_chain_image_index] = AK::move(imported_texture);
        return true;
    }

    VkDevice device { VK_NULL_HANDLE };
    VkPhysicalDevice physical_device { VK_NULL_HANDLE };
    VkRenderPass render_pass { VK_NULL_HANDLE };
    VkSampler sampler { VK_NULL_HANDLE };
    VkDescriptorSetLayout descriptor_set_layout { VK_NULL_HANDLE };
    VkDescriptorPool descriptor_pool { VK_NULL_HANDLE };
    VkPipelineLayout pipeline_layout { VK_NULL_HANDLE };
    VkPipeline pipeline { VK_NULL_HANDLE };
    PFN_vkGetMemoryFdPropertiesKHR get_memory_fd_properties { nullptr };
    static constexpr size_t imported_texture_slot_count { 2 };
    RefPtr<ImportedTexture> imported_textures[imported_texture_slot_count];
    size_t next_imported_texture_slot { 0 };
    // The GPU may still be drawing a frame when the texture it samples leaves the slots above, as when another tab is
    // shown, and must not lose the texture meanwhile. The window waits for the frame it last drew into an image of the
    // swap chain before it draws into that image again, so each image keeps the texture of its latest frame until then.
    Vector<RefPtr<ImportedTexture>> textures_sampled_by_latest_frame_of_swap_chain_images;
};

// Whether one of the queue families of the window's device can present to it.
static bool can_present_to(QVulkanWindow& window)
{
    auto* physical_device = window.physicalDevice();
    u32 queue_family_count = 0;
    vkGetPhysicalDeviceQueueFamilyProperties(physical_device, &queue_family_count, nullptr);
    for (u32 queue_family_index = 0; queue_family_index < queue_family_count; ++queue_family_index) {
        if (window.vulkanInstance()->supportsPresent(physical_device, queue_family_index, &window))
            return true;
    }
    return false;
}

// Whether the window system has refused to present the window of a view.
static bool s_vulkan_windows_cannot_present { false };

struct PageHost::VulkanWindowRenderer final : public QVulkanWindowRenderer {
    AK_ALLOC_WITH_KMALLOC;

    VulkanWindowRenderer(PageHost& host, QVulkanWindow& window)
        : m_host(host)
        , m_window(window)
    {
    }

    virtual void preInitResources() override
    {
        if (!can_present_to(m_window))
            m_host.fall_back_from_vulkan_window();
    }

    virtual void releaseSwapChainResources() override
    {
        m_host.m_vulkan_window_supports_alpha_blending.clear();
        m_renderer.release_pipeline();
        // The window has waited for every frame it drew into the images of the swap chain that goes away.
        m_renderer.textures_sampled_by_latest_frame_of_swap_chain_images.clear();
    }

    virtual void releaseResources() override
    {
        m_host.m_vulkan_window_supports_alpha_blending.clear();
        m_renderer.release();
    }

    virtual void logicalDeviceLost() override
    {
        m_renderer.release();
    }

    virtual void physicalDeviceLost() override
    {
        m_renderer.release();
    }

    virtual void startNextFrame() override
    {
        m_host.update_vulkan_alpha_blending_support();
        auto content_serial = m_host.m_page_window_content_serial;

        auto command_buffer = m_window.currentCommandBuffer();
        auto target_size = m_window.swapChainImageSize();
        auto render_pass = m_window.defaultRenderPass();
        auto framebuffer = m_window.currentFramebuffer();

        if (command_buffer == VK_NULL_HANDLE || render_pass == VK_NULL_HANDLE || framebuffer == VK_NULL_HANDLE || target_size.isEmpty()) {
            m_window.frameReady();
            return;
        }

        auto* view = m_host.m_shown_view;
        auto paintable = view ? view->current_paintable() : Optional<WebContentView::Paintable> {};
        bool can_render = paintable.has_value()
            && !paintable->bitmap_size.is_empty()
            && m_renderer.prepare(m_window);
        if (can_render && !m_renderer.can_render(*paintable->shared_image_buffer)) {
            // NB: Reading every frame back from GPU memory would be slow, so a frame in a format or layout we cannot
            //     import makes the Compositor share the frames of this host's views as bitmaps instead. A frame kept
            //     from backing stores that are gone may be from an old allocation, and says nothing about the frames
            //     to come.
            if (!paintable->shared_image_buffer->bitmap_if_present() && paintable->bitmap_id >= 0 && m_renderer.cannot_import_frames_like(*paintable->shared_image_buffer)) {
                m_host.m_vulkan_window_cannot_import_frames = true;
                for (auto* view_of_host : m_host.m_views)
                    view_of_host->set_presents_from_cpu_memory(true);
            }
            can_render = false;
        }
        if (!can_render) {
            m_window.frameReady();
            m_host.fall_back_to_bitmap_rendering();
            return;
        }

        auto background_color = view->page_background_color();
        VkClearColorValue clear_color {
            {
                static_cast<float>(background_color.red()) / 255.0f,
                static_cast<float>(background_color.green()) / 255.0f,
                static_cast<float>(background_color.blue()) / 255.0f,
                1.0f,
            },
        };
        VkClearDepthStencilValue clear_depth_stencil { 1.0f, 0 };
        VkClearValue clear_values[2] {};
        clear_values[0].color = clear_color;
        clear_values[1].depthStencil = clear_depth_stencil;

        VkRenderPassBeginInfo render_pass_begin_info {
            .sType = VK_STRUCTURE_TYPE_RENDER_PASS_BEGIN_INFO,
            .pNext = nullptr,
            .renderPass = render_pass,
            .framebuffer = framebuffer,
            .renderArea = {
                .offset = { 0, 0 },
                .extent = {
                    .width = static_cast<u32>(target_size.width()),
                    .height = static_cast<u32>(target_size.height()),
                },
            },
            .clearValueCount = 2,
            .pClearValues = clear_values,
        };
        vkCmdBeginRenderPass(command_buffer, &render_pass_begin_info, VK_SUBPASS_CONTENTS_INLINE);

        // A Wayland child can have a different preferred scale from its parent. The shader compares the target
        // with the frame in view pixels, while the viewport and the clear rectangles use swap chain pixels.
        auto window_ratio = m_window.devicePixelRatio();
        auto view_size = swap_chain_size_in_view_pixels(target_size, window_ratio, view->device_pixel_ratio());
        bool rendered = m_renderer.render(command_buffer, m_window.currentSwapChainImageIndex(), *paintable->shared_image_buffer, paintable->bitmap_size, target_size, view_size, view->scales_frames_to_fit());

        if (rendered && m_host.m_vulkan_window_supports_alpha_blending.value_or(false)) {
            // Clear the regions covered by hover-expanded browser chrome to transparent so widgets painted in the
            // backing store show through this native window. Top and side overlays can be visible together.
            auto punch_transparent_rect = [&](QRect const& rect) {
                if (rect.isEmpty())
                    return;

                VkClearAttachment clear_attachment {
                    .aspectMask = VK_IMAGE_ASPECT_COLOR_BIT,
                    .colorAttachment = 0,
                    .clearValue = { .color = { .float32 = { 0.0f, 0.0f, 0.0f, 0.0f } } },
                };

                VkClearRect clear_rect {
                    .rect = {
                        .offset = { rect.x(), rect.y() },
                        .extent = { static_cast<u32>(rect.width()), static_cast<u32>(rect.height()) },
                    },
                    .baseArrayLayer = 0,
                    .layerCount = 1,
                };

                vkCmdClearAttachments(command_buffer, 1, &clear_attachment, 1, &clear_rect);
            };

            auto left_width = clamp(qRound(view->m_vertical_tab_overlay_left * window_ratio), 0, target_size.width());
            auto right_start = right_overlay_start(m_window.width(), view->m_vertical_tab_overlay_right, window_ratio, target_size.width());
            auto top_height = clamp(qRound(view->m_bookmarks_bar_overlay_height * window_ratio), 0, target_size.height());
            punch_transparent_rect({ 0, 0, left_width, target_size.height() });
            punch_transparent_rect({ right_start, 0, target_size.width() - right_start, target_size.height() });
            punch_transparent_rect({ 0, 0, target_size.width(), top_height });
        }

        vkCmdEndRenderPass(command_buffer);
        m_window.frameReady();
        if (!rendered) {
            m_host.fall_back_to_bitmap_rendering();
            return;
        }
        m_host.m_presented_page_window_size = target_size;
        m_host.m_presented_page_window_ratio = window_ratio;
        m_host.m_presented_page_window_content_serial = content_serial;
    }

    PageHost& m_host;
    QVulkanWindow& m_window;
    VulkanRenderer m_renderer;
};

namespace {

class ExposeWatcher final : public QObject {
public:
    AK_ALLOC_WITH_KMALLOC;

    ExposeWatcher(QObject* parent, Function<void()> on_exposed)
        : QObject(parent)
        , m_on_exposed(move(on_exposed))
    {
    }

private:
    virtual bool eventFilter(QObject* watched, QEvent* event) override
    {
        if (event->type() == QEvent::Expose && static_cast<QWindow*>(watched)->isExposed()) {
            watched->removeEventFilter(this);
            m_on_exposed();
        }
        return false;
    }

    Function<void()> m_on_exposed;
};

}

struct PageHost::VulkanWindow final : public QVulkanWindow {
    AK_ALLOC_WITH_KMALLOC;

    explicit VulkanWindow(PageHost& host)
        : m_host(&host)
    {
    }

    void clear_host()
    {
        m_host = nullptr;
    }

    virtual QVulkanWindowRenderer* createRenderer() override
    {
        if (!m_host)
            return nullptr;
        return new VulkanWindowRenderer(*m_host, *this);
    }

    virtual bool event(QEvent* event) override
    {
        // NB: Every step of a resize asks to present again, which recreates the swap chain at the new size only to show
        //     the same frame in it. Until the page has a frame for the new size, keep the last one on screen. Its
        //     surface keeps its size until it presents again, and the view paints the edge it leaves bare.
        if (m_host && event->type() == QEvent::UpdateRequest && m_host->vulkan_window_update_would_only_resize())
            return true;
        auto handled = QVulkanWindow::event(event);
        if (m_host && event->type() == QEvent::Expose)
            m_host->vulkan_window_exposure_changed();
        if (m_host && event->type() == QEvent::DevicePixelRatioChange) {
            m_host->update_vulkan_window_mask();
            requestUpdate();
        }
        return handled;
    }

    PageHost* m_host { nullptr };
};

void PageHost::create_page_window()
{
#ifdef LADYBIRD_HAS_WAYLAND_GPU_QUERY
    if (create_page_surface())
        return;
#endif
    create_vulkan_window();
}

void PageHost::destroy_page_window()
{
#ifdef LADYBIRD_HAS_WAYLAND_GPU_QUERY
    // NB: A page can outlive the views of the host, and must get back the backing stores the compositor of the desktop
    //     held.
    if (m_page_surface)
        destroy_page_surface();
#endif
    destroy_vulkan_window();
}

void PageHost::shown_view_changed()
{
#ifdef LADYBIRD_HAS_WAYLAND_GPU_QUERY
    // An image over the page belongs to the page of the view that was shown.
    if (m_page_surface)
        m_page_surface->hide_overlay();
#endif
    update_vulkan_window_mask();
    present_frame_of_shown_view();
}

// A host that is given another view to show keeps the frame it has on screen until that view has one, for a short
// time. Whatever Qt paints over the page of that view shows at once.
bool PageHost::keeps_frame_of_view_shown_before() const
{
    if (!m_shown_view || !m_time_left_to_keep_frame_of_view_shown_before.isActive() || m_shown_view->current_paintable().has_value())
        return false;
    return !m_shown_view->is_page_covered_by_overlay() && !m_shown_view->has_floating_surface_over_page();
}

// Qt paints the frames that the page's window cannot show, which is fastest from CPU memory.
bool PageHost::qt_paints_every_frame() const
{
#ifdef LADYBIRD_HAS_WAYLAND_GPU_QUERY
    if (m_page_surface)
        return false;
#endif
    return !m_vulkan_window || m_vulkan_window_cannot_import_frames;
}

void PageHost::create_vulkan_window()
{
    auto* instance = vulkan_instance();
    if (!instance || s_vulkan_windows_cannot_present)
        return;

    m_vulkan_window = new VulkanWindow(*this);
    m_vulkan_window->setVulkanInstance(instance);
    if (auto const& gpu = presentation_gpu(); gpu.has_value())
        m_vulkan_window->setPhysicalDeviceIndex(gpu->physical_device_index);
    m_vulkan_window->setDeviceExtensions(vulkan_dmabuf_device_extensions());
    // NB: Without this, QVulkanWindow destroys its device every time the window is unexposed, which on Wayland happens
    //     whenever the compositor is late with a frame callback, as it often is during a resize.
    m_vulkan_window->setFlags(QVulkanWindow::PersistentResources);

    // Request an alpha channel so QVulkanWindow builds a blending swapchain (pre/post-multiplied composite alpha). This
    // lets us punch transparent holes for hover-expanded vertical tabs, which this native window would otherwise occlude.
    auto surface_format = m_vulkan_window->requestedFormat();
    surface_format.setAlphaBufferSize(8);
    // NB: With a swap interval, Qt on Wayland blocks the UI thread before every present until the compositor sends a
    //     frame callback for the previous one, for up to 100 ms. Updates are still paced by frame callbacks without it,
    //     as QWindow::requestUpdate() waits for them without blocking.
    if (QGuiApplication::platformName() == "wayland")
        surface_format.setSwapInterval(0);
    m_vulkan_window->setFormat(surface_format);

    m_vulkan_window->setPreferredColorFormats({
        VK_FORMAT_B8G8R8A8_UNORM,
        VK_FORMAT_R8G8B8A8_UNORM,
    });

    m_vulkan_window_container = create_native_window_container(*m_vulkan_window, *m_covered_widget);
    m_vulkan_window_container->setGeometry(m_covered_widget->rect());
    m_vulkan_window_container->hide();

    m_unexposed_vulkan_window_timer.setSingleShot(true);
    m_unexposed_vulkan_window_timer.setInterval(500);
    QObject::connect(&m_unexposed_vulkan_window_timer, &QTimer::timeout, this, [this] { remap_unexposed_vulkan_window(); });
}

void PageHost::set_vulkan_window_container_visible(bool visible)
{
    if (!visible)
        m_presented_page_window_size = {};
    if (m_vulkan_window_container)
        m_vulkan_window_container->setVisible(visible);
}

bool PageHost::vulkan_window_update_would_only_resize() const
{
    // NB: Elsewhere, the page's window is opaque wherever it has not presented to, and covers the view's painting.
    if (!m_vulkan_window || m_presented_page_window_size.isEmpty() || QGuiApplication::platformName() != "wayland")
        return false;
    // NB: A frame scaled to fit the view has to be scaled again for its new size.
    if (m_shown_view && m_shown_view->scales_frames_to_fit())
        return false;
    if (m_presented_page_window_content_serial != m_page_window_content_serial || m_presented_page_window_ratio != m_vulkan_window->devicePixelRatio())
        return false;
    // NB: The compositor doesn't clip the page's window to the browser window, so a window that shrinks presents again.
    auto size = m_vulkan_window->size() * m_vulkan_window->devicePixelRatio();
    return size != m_presented_page_window_size && size.width() >= m_presented_page_window_size.width() && size.height() >= m_presented_page_window_size.height();
}

QRect PageHost::rect_covered_by_page_window() const
{
#ifdef LADYBIRD_HAS_WAYLAND_GPU_QUERY
    if (m_page_surface)
        return m_page_surface_rect;
#endif
    // NB: Hover-expanded chrome punches strips out of the page's window, but it covers them itself.
    if (!m_vulkan_window_container || !m_vulkan_window_container->isVisible() || !m_shown_view)
        return {};
    return { QPoint { 0, 0 }, swap_chain_size_in_view_pixels(m_presented_page_window_size, m_presented_page_window_ratio, m_shown_view->device_pixel_ratio()) };
}

// Qt paints the page of the shown view in that view, wherever the page's window does not cover it.
void PageHost::have_qt_paint_page()
{
    if (m_shown_view)
        m_shown_view->update();
    else
        m_covered_widget->update();
}

void PageHost::vulkan_window_exposure_changed()
{
    if (!m_vulkan_window)
        return;
    if (m_vulkan_window->isExposed()) {
        m_remapped_unexposed_vulkan_window = false;
        m_unexposed_vulkan_window_timer.stop();
        return;
    }
    if (!m_remapped_unexposed_vulkan_window)
        m_unexposed_vulkan_window_timer.start();
}

void PageHost::remap_unexposed_vulkan_window()
{
    // NB: Qt stops presenting a window on Wayland when the compositor is late with a frame callback, and only presents
    //     again once one arrives. But a window that does not present is never sent one, which can leave the page
    //     frozen after a resize. Mapping the window again gets it going, once the window it is in is shown again.
    if (!m_vulkan_window || m_vulkan_window->isExposed() || !m_vulkan_window_container || !m_vulkan_window_container->isVisible())
        return;
    if (m_remapped_unexposed_vulkan_window)
        return;
    auto* top_level_window = m_covered_widget->window()->windowHandle();
    if (!top_level_window)
        return;
    if (!top_level_window->isExposed()) {
        // NB: A minimized window can stay unexposed for a long time, so wait for it rather than poll.
        if (!m_top_level_expose_watcher)
            m_top_level_expose_watcher = new ExposeWatcher(this, [this] { vulkan_window_exposure_changed(); });
        top_level_window->installEventFilter(m_top_level_expose_watcher);
        return;
    }
    m_remapped_unexposed_vulkan_window = true;
    set_vulkan_window_container_visible(false);
    set_vulkan_window_container_visible(true);
    m_vulkan_window->requestUpdate();
}

void PageHost::fall_back_to_bitmap_rendering()
{
    // This may be invoked from within QVulkanWindow's startNextFrame(), i.e. while a frame is in flight. Hiding the
    // container synchronously destroys the window's swap chain and nulls out its Vulkan function pointers before Qt's
    // endFrame() finishes presenting the current frame, which crashes inside Qt. Defer the hide to the next event loop
    // iteration so the in-flight frame first completes on a valid swap chain.
    QTimer::singleShot(0, this, [this]() {
        set_vulkan_window_container_visible(false);
        have_qt_paint_page();
    });
}

void PageHost::fall_back_from_vulkan_window()
{
    if (!s_vulkan_windows_cannot_present) {
        dbgln("The window system cannot present frames drawn with Vulkan, so Qt shows the pages instead");
        s_vulkan_windows_cannot_present = true;
    }
    // NB: This is invoked while QVulkanWindow initializes, which must finish before the window is destroyed.
    QTimer::singleShot(0, this, [this] {
        destroy_vulkan_window();
        for (auto* view : m_views)
            view->set_presents_from_cpu_memory(true);
        present_frame_of_shown_view();
    });
}

void PageHost::destroy_vulkan_window()
{
    if (m_vulkan_window)
        m_vulkan_window->clear_host();

    if (m_vulkan_window_container) {
        delete m_vulkan_window_container;
        m_vulkan_window_container = nullptr;
        m_vulkan_window = nullptr;
        return;
    }

    delete m_vulkan_window;
    m_vulkan_window = nullptr;
}

bool PageHost::vulkan_window_can_show_frame_of_shown_view() const
{
    auto paintable = m_shown_view ? m_shown_view->current_paintable() : Optional<WebContentView::Paintable> {};
    if (!paintable.has_value())
        return false;

    return paintable->shared_image_buffer->linux_dmabuf_handle();
}

void PageHost::present_frame_of_shown_view()
{
#ifdef LADYBIRD_HAS_WAYLAND_GPU_QUERY
    release_retired_backing_stores_no_longer_painted();
#endif
    ++m_page_window_content_serial;

    if (!m_shown_view) {
#ifdef LADYBIRD_HAS_WAYLAND_GPU_QUERY
        if (m_page_surface) {
            hide_page_surface();
            return;
        }
#endif
        set_vulkan_window_container_visible(false);
        return;
    }
    if (m_shown_view->current_paintable().has_value())
        m_time_left_to_keep_frame_of_view_shown_before.stop();

#ifdef LADYBIRD_HAS_WAYLAND_GPU_QUERY
    if (m_page_surface) {
        // A hidden view keeps its backing stores, as switching costs the page all of them.
        if (m_covered_widget->isVisible())
            m_shown_view->set_presents_from_cpu_memory(m_shown_view->presents_from_cpu_memory_while_covered());
        update_page_surface(PageSurfaceContent::MayHaveChanged);
        return;
    }
#endif

    m_shown_view->set_presents_from_cpu_memory(qt_paints_every_frame() || m_shown_view->presents_from_cpu_memory_while_covered());

    if (m_shown_view->is_page_covered_by_overlay()) {
        QTimer::singleShot(0, this, [this] {
            if (!m_shown_view || !m_shown_view->is_page_covered_by_overlay())
                return;
            set_vulkan_window_container_visible(false);
            have_qt_paint_page();
        });
        return;
    }

    if (m_vulkan_window) {
        if (keeps_frame_of_view_shown_before())
            return;
        // NB: The page is painted by Qt while a card floats over it, so that the card shows above it.
        if (!vulkan_window_can_show_frame_of_shown_view() || m_shown_view->has_floating_surface_over_page()) {
            set_vulkan_window_container_visible(false);
            have_qt_paint_page();
            return;
        }

        set_vulkan_window_container_visible(true);
        m_vulkan_window->requestUpdate();
        return;
    }

    have_qt_paint_page();
}

bool PageHost::eventFilter(QObject* watched, QEvent* event)
{
    switch (event->type()) {
#ifdef LADYBIRD_HAS_WAYLAND_GPU_QUERY
    case QEvent::ScreenChangeInternal:
    case QEvent::DevicePixelRatioChange:
        if (m_page_surface && watched == m_covered_widget) {
            QTimer::singleShot(0, this, [this] {
                place_page_surface_again();
                if (m_page_surface && m_shown_view)
                    emit m_shown_view->image_overlay_needs_update();
            });
        }
        break;
#endif
    case QEvent::Resize:
        if (watched == m_covered_widget) {
            update_vulkan_window_geometry();
#ifdef LADYBIRD_HAS_WAYLAND_GPU_QUERY
            // NB: The page surface would stick out of a browser window that shrinks, so it is cropped to the widget.
            auto device_pixel_ratio = m_shown_view ? m_shown_view->device_pixel_ratio() : m_covered_widget->devicePixelRatioF();
            if (m_page_surface && !QRect { QPoint { 0, 0 }, m_covered_widget->size() * device_pixel_ratio }.contains(m_page_surface_rect))
                update_page_surface(PageSurfaceContent::Unchanged);
#endif
            break;
        }
        [[fallthrough]];
    case QEvent::Move:
        // NB: Qt knows nothing of the page surface, which has to follow the covered widget wherever a widget that
        //     widget is in moves or resizes, such as while the page slides along with the sidebar.
        if (!static_cast<QWidget*>(watched)->isWindow())
            place_page_surface_again();
        break;
    case QEvent::ParentChange:
        watch_widgets_that_place_the_page();
        place_page_surface_again();
        break;
    case QEvent::Show:
        if (watched == m_covered_widget)
            covered_widget_was_shown();
        break;
    case QEvent::Hide:
        if (watched == m_covered_widget)
            covered_widget_was_hidden();
        break;
    default:
        break;
    }
    return QObject::eventFilter(watched, event);
}

void PageHost::place_page_surface_again()
{
#ifdef LADYBIRD_HAS_WAYLAND_GPU_QUERY
    // NB: Presenting the frame again places it, and crops it to what the widgets the covered widget is in still show of
    //     it.
    if (m_page_surface && m_page_surface->is_showing())
        update_page_surface(PageSurfaceContent::Unchanged);
#endif
}

void PageHost::covered_widget_was_shown()
{
#ifdef LADYBIRD_HAS_WAYLAND_GPU_QUERY
    if (m_page_surface)
        present_frame_of_shown_view();
#endif
}

void PageHost::covered_widget_was_hidden()
{
#ifdef LADYBIRD_HAS_WAYLAND_GPU_QUERY
    if (m_page_surface)
        hide_page_surface();
#endif
}

#ifdef LADYBIRD_HAS_WAYLAND_GPU_QUERY
struct BackingStoreWaitingForRelease {
    u64 page_id { 0 };
    i32 bitmap_id { -1 };
};

// The backing stores that views are done with while the compositor of the desktop may still read them from a page
// surface. The page they belong to can stop displaying the tab before the compositor is done.
static Vector<BackingStoreWaitingForRelease>& backing_stores_waiting_for_release()
{
    static Vector<BackingStoreWaitingForRelease> backing_stores;
    return backing_stores;
}

struct RetiredBackingStore {
    u64 page_id;
    i32 bitmap_id;
    u64 device;
    u64 inode;
    NonnullRefPtr<BackingStoreRelease> release;
};

// The backing stores that a page surface held when it went away, which a view or the compositor of the desktop may still
// read. There is one for a backing store, however many page surfaces held it.
static Vector<RetiredBackingStore>& retired_backing_stores()
{
    static Vector<RetiredBackingStore> backing_stores;
    return backing_stores;
}

// NB: A view that moves to another window shows the same backing store in the page surface of that window, so more than
//     one page surface can hold a backing store.
bool PageHost::some_page_surface_holds_backing_store(u64 page_id, i32 bitmap_id)
{
    bool is_held = false;
    for_each([&](PageHost& host) {
        is_held = is_held || (host.m_page_surface && host.m_page_surface->holds_backing_store(page_id, bitmap_id));
    });
    return is_held;
}

void PageHost::hand_back_backing_store_once_no_page_surface_holds_it(u64 page_id, i32 bitmap_id)
{
    if (!some_page_surface_holds_backing_store(page_id, bitmap_id)) {
        WebContentView::release_backing_store_to_page(page_id, bitmap_id);
        return;
    }
    auto& waiting = backing_stores_waiting_for_release();
    if (!waiting.contains([&](auto const& store) { return store.page_id == page_id && store.bitmap_id == bitmap_id; }))
        waiting.append({ page_id, bitmap_id });
}

void PageHost::hand_back_backing_stores_that_no_page_surface_holds()
{
    auto& waiting = backing_stores_waiting_for_release();
    for (size_t i = waiting.size(); i-- > 0;) {
        if (some_page_surface_holds_backing_store(waiting[i].page_id, waiting[i].bitmap_id))
            continue;
        auto store = waiting.take(i);
        WebContentView::release_backing_store_to_page(store.page_id, store.bitmap_id);
    }
}

bool PageHost::keeps_backing_store_until_desktop_compositor_releases_it(u64 page_id, i32 bitmap_id)
{
    auto& retired = retired_backing_stores();
    if (auto index = retired.find_first_index_if([&](auto const& store) { return store.page_id == page_id && store.bitmap_id == bitmap_id; }); index.has_value()) {
        auto& release = *retired[*index].release;
        auto handled = release.view_finished_reading();
        if (release.is_released())
            retired.remove(*index);
        if (handled)
            return true;
    }
    // NB: The compositor of the desktop may read a frame until it releases its buffer, which it does once another frame
    //     replaced it on screen. The Compositor must not paint into the backing store until then.
    if (!some_page_surface_holds_backing_store(page_id, bitmap_id))
        return false;
    hand_back_backing_store_once_no_page_surface_holds_it(page_id, bitmap_id);
    return true;
}

bool PageHost::create_page_surface()
{
    m_page_surface = WaylandPageSurface::create();
    if (!m_page_surface)
        return false;

    m_page_surface->on_backing_store_released = [](u64, i32) {
        hand_back_backing_stores_that_no_page_surface_holds();
    };
    m_page_surface->on_ready_to_present = [this] {
        present_frame_of_shown_view();
    };
    m_page_surface->on_display_refreshed = [this](auto refresh_time, auto refresh_interval) {
        if (m_shown_view)
            m_shown_view->did_refresh_display(refresh_time, refresh_interval);
    };
    return true;
}

bool PageHost::page_surface_can_show_frames() const
{
    if (!m_page_surface || m_page_surface_failed || !m_shown_view || !m_covered_widget->isVisible())
        return false;
    // NB: Whatever Qt paints over the page has to be under the page surface, so Qt paints the page then.
    if (m_shown_view->is_page_covered_by_overlay() || m_shown_view->has_floating_surface_over_page())
        return false;
    // NB: The page surface leaves the strips that hover-expanded chrome covers to Qt, except for a frame scaled to fit.
    auto has_hover_expanded_chrome = m_shown_view->m_vertical_tab_overlay_left != 0 || m_shown_view->m_vertical_tab_overlay_right != 0 || m_shown_view->m_bookmarks_bar_overlay_height != 0;
    return !m_shown_view->scales_frames_to_fit() || !has_hover_expanded_chrome;
}

HashTable<Gfx::SharedImageBuffer const*> PageHost::backing_stores_of_views() const
{
    HashTable<Gfx::SharedImageBuffer const*> backing_stores;
    for (auto* view : m_views) {
        for (auto const* backing_store : view->backing_stores().shared_image_buffers())
            backing_stores.set(backing_store);
    }
    return backing_stores;
}

// The page surface keeps a buffer for each backing store that it showed, of every view of the host, so that showing a
// tab again costs nothing. A buffer keeps the dma-buf of its backing store with the compositor of the desktop, so it
// goes as soon as its backing store does, whether or not the view is shown.
void PageHost::view_let_go_of_backing_stores()
{
    if (m_page_surface)
        m_page_surface->forget_buffers_except(backing_stores_of_views());
}

void PageHost::browser_window_commits_after_painting_page()
{
    // NB: Qt commits the browser window right after it paints it, which shows what the page surface committed while
    //     synchronized. After that, the page surface can show each frame at once again, unless it committed more in
    //     the meantime, which only the browser window's next commit may show.
    if (m_page_surface && m_page_surface->is_synchronized()) {
        QTimer::singleShot(0, this, [this, commit_count = m_page_surface->commit_count()] {
            if (m_page_surface && m_page_surface->commit_count() == commit_count)
                m_page_surface->set_synchronized(false);
        });
    }
}

void PageHost::hide_page_surface()
{
    // NB: Qt paints the page from here on, and shows it once the browser window commits. The page surface stays on
    //     screen until that commit, as hiding it any sooner would show whatever Qt last painted under it.
    if (m_page_surface->is_showing())
        m_page_surface->set_synchronized(true);
    m_page_surface->hide();
    if (!m_page_surface_rect.isEmpty()) {
        m_page_surface_rect = {};
        have_qt_paint_page();
    }
}

void PageHost::update_page_surface(PageSurfaceContent content)
{
    if (keeps_frame_of_view_shown_before())
        return;
    auto paintable = m_shown_view ? m_shown_view->current_paintable() : Optional<WebContentView::Paintable> {};
    auto const* dmabuf = paintable.has_value() ? paintable->shared_image_buffer->linux_dmabuf_handle() : nullptr;
    auto* parent = m_covered_widget->window()->windowHandle();
    if (!page_surface_can_show_frames() || !dmabuf || !parent || paintable->bitmap_size.is_empty() || m_shown_view->m_viewport_size.is_empty()) {
        hide_page_surface();
        have_qt_paint_page();
        return;
    }
    auto& view = *m_shown_view;
    auto device_pixel_ratio = view.device_pixel_ratio();
    auto viewport_size = view.m_viewport_size;

    // NB: Some compositors take a dma-buf in a layout that they cannot import, and show garbage.
    auto const& gpu = presentation_gpu();
    auto modifier = wayland_modifier_for_layout(dmabuf->modifier, gpu.has_value() ? gpu->drm_format_modifiers.span() : ReadonlySpan<u64> {});
    if (!modifier.has_value()) {
        dbgln("PageHost: The compositor cannot import a page frame with modifier {:#x}", dmabuf->modifier);
        give_up_on_page_surface();
        return;
    }

    // The frame is shown one dma-buf pixel per device pixel from the top left of the covered widget, unless frames are
    // scaled to fit. A frame can be smaller than the widget while it catches up with a resize, and the view paints the
    // rest. Where the frame goes in the widget, in device pixels, and the part of the frame that the page surface shows.
    auto bitmap_size = paintable->bitmap_size;
    QRect frame_rect;
    QRect source;
    QRect target;
    if (view.scales_frames_to_fit()) {
        auto fitted = WebContentView::rect_fitting_frame(bitmap_size, viewport_size);
        frame_rect = { fitted.x(), fitted.y(), fitted.width(), fitted.height() };
        source = { 0, 0, bitmap_size.width(), bitmap_size.height() };
        target = frame_rect;
    } else {
        // NB: The widget can already be smaller than the viewport the page has, and the compositor doesn't clip the
        //     page surface to the browser window.
        auto widget_size = m_covered_widget->size() * device_pixel_ratio;
        frame_rect = { 0, 0, min(min(bitmap_size.width(), viewport_size.width()), widget_size.width()), min(min(bitmap_size.height(), viewport_size.height()), widget_size.height()) };
        // NB: Hover-expanded chrome paints in the view over strips of the page, which the page surface would cover.
        auto left = qRound(view.m_vertical_tab_overlay_left * device_pixel_ratio);
        auto right = qRound(view.m_vertical_tab_overlay_right * device_pixel_ratio);
        auto top = qRound(view.m_bookmarks_bar_overlay_height * device_pixel_ratio);
        source = frame_rect.intersected({ left, top, widget_size.width() - left - right, widget_size.height() - top });
        // NB: Qt clips the widget to the widgets it is in, such as while the page slides along with a toggling sidebar,
        //     but the compositor clips the page surface to nothing.
        auto shown = rect_shown_in_window();
        source &= QRect { qRound(shown.x() * device_pixel_ratio), qRound(shown.y() * device_pixel_ratio), qRound(shown.width() * device_pixel_ratio), qRound(shown.height() * device_pixel_ratio) };
        target = source;
    }

    auto widget_position = position_in_surface_of(*parent, QPoint { 0, 0 });
    auto rect = m_page_surface->surface_rect(*parent, widget_position, target);
    if (!rect.has_value()) {
        give_up_on_page_surface();
        return;
    }
    WaylandPageSurface::Frame frame {
        .shared_image_buffer = *paintable->shared_image_buffer,
        .dmabuf = *dmabuf,
        .modifier = *modifier,
        .page_id = paintable->page_id,
        .bitmap_id = paintable->bitmap_id,
        .source = source,
        .position = rect->topLeft(),
        .destination = rect->size(),
        .has_new_content = content == PageSurfaceContent::MayHaveChanged,
    };

    // NB: The layout of the browser window changes on screen when it commits next, and so does the position of the page
    //     surface. Whatever else changes in where the frame goes waits for that commit too, such as the crop to a
    //     shrinking window, which would otherwise show before the window has shrunk.
    // NB: A page surface that comes back covers what Qt painted over the page, such as the address field's suggestions,
    //     which also come off the rest of the browser window with its next commit.
    if (!m_page_surface->is_showing() || m_page_surface->would_change_placement(frame))
        m_page_surface->set_synchronized(true);

    auto result = m_page_surface->present(*parent, frame);
    if (result == WaylandPageSurface::PresentResult::Failed) {
        give_up_on_page_surface();
        return;
    }

    // NB: The view paints what the page surface leaves bare, which only grows when the surface shows less. The strips
    //     that the surface leaves to hover-expanded chrome are covered by that chrome.
    QRect covered_rect;
    if (m_page_surface->is_showing())
        covered_rect = result == WaylandPageSurface::PresentResult::Presented ? frame_rect : m_page_surface_rect;
    if (!covered_rect.contains(m_page_surface_rect))
        view.update();
    // NB: Nothing else may make the browser window commit, so have Qt repaint a pixel of it. Qt drops updates to any
    //     part of the view that the widgets it is in clip away.
    else if (result == WaylandPageSurface::PresentResult::Presented && m_page_surface->needs_parent_commit())
        view.update(QRect { rect_shown_in_window().topLeft(), QSize { 1, 1 } });
    m_page_surface_rect = covered_rect;
    if (result == WaylandPageSurface::PresentResult::Presented)
        m_page_surface_position = frame.position;
}

// The part of the covered widget that the widgets it is in do not clip away, in its coordinates.
QRect PageHost::rect_shown_in_window() const
{
    auto shown = m_covered_widget->rect();
    for (auto* ancestor = m_covered_widget->parentWidget(); ancestor && !ancestor->isWindow(); ancestor = ancestor->parentWidget())
        shown &= QRect { m_covered_widget->mapFrom(ancestor, QPoint { 0, 0 }), ancestor->size() };
    return shown;
}

QPoint PageHost::position_in_surface_of(QWindow const& parent, QPoint position) const
{
    auto frame_margins = parent.frameMargins();
    return m_covered_widget->mapTo(m_covered_widget->window(), position) + QPoint { frame_margins.left(), frame_margins.top() };
}

bool PageHost::show_image_over_page(QImage const& image, QPoint position)
{
    auto* parent = m_covered_widget->window()->windowHandle();
    if (!m_page_surface || !m_shown_view || !parent || !m_page_surface->show_overlay(*parent, image, position_in_surface_of(*parent, position)))
        return false;
    // NB: The overlay changes on screen when the browser window commits next, so have Qt repaint a pixel of it.
    m_shown_view->update(0, 0, 1, 1);
    return true;
}

void PageHost::hide_image_over_page()
{
    if (!m_page_surface)
        return;
    m_page_surface->hide_overlay();
    if (m_shown_view)
        m_shown_view->update(0, 0, 1, 1);
}

void PageHost::destroy_page_surface()
{
    m_page_surface->retire_buffers([](WaylandPageSurface::HeldBackingStore const& held) -> Function<void()> {
        bool view_finished_reading = backing_stores_waiting_for_release().remove_first_matching([&](auto const& store) { return store.page_id == held.page_id && store.bitmap_id == held.bitmap_id; });
        if (held.bitmap_id < 0)
            return {};
        // NB: A page surface that went away before this one can have held the backing store too, as a view that moves to
        //     another window shows it in both. The backing store goes back once, after the compositor of the desktop
        //     has released the buffers of both.
        auto& retired = retired_backing_stores();
        auto is_this_backing_store = [&](auto const& store) { return store.page_id == held.page_id && store.bitmap_id == held.bitmap_id; };
        retired.remove_all_matching([&](auto const& store) { return is_this_backing_store(store) && store.release->is_released(); });
        auto index = retired.find_first_index_if(is_this_backing_store);
        if (!index.has_value()) {
            auto release = make_ref_counted<BackingStoreRelease>([page_id = held.page_id, bitmap_id = held.bitmap_id] { hand_back_backing_store_once_no_page_surface_holds_it(page_id, bitmap_id); });
            retired.append({ held.page_id, held.bitmap_id, static_cast<u64>(held.device), static_cast<u64>(held.inode), AK::move(release) });
            index = retired.size() - 1;
        }
        auto release = retired[*index].release;
        release->compositor_holds_buffer();
        if (view_finished_reading)
            release->view_finished_reading();
        return [release = AK::move(release)] { release->compositor_released_buffer(); };
    });
    m_page_surface = nullptr;
    m_page_surface_rect = {};
    // NB: Unheld stores do not need to wait for a Wayland release. Held stores moved their acknowledgements above.
    hand_back_backing_stores_that_no_page_surface_holds();
    release_retired_backing_stores_no_longer_painted();
}

void PageHost::forget_backing_stores_of_view_that_left()
{
    // NB: The backing stores of a view that went away are gone, and the page surface must not take another one that is
    //     allocated at the same address for one of them.
    if (m_page_surface)
        m_page_surface->forget_buffers_except(backing_stores_of_views());
    release_retired_backing_stores_no_longer_painted();
}

void PageHost::release_retired_backing_stores_no_longer_painted()
{
    auto& retired = retired_backing_stores();
    // NB: A completed lease must not intercept the release of a later presentation of the same backing store.
    retired.remove_all_matching([](auto const& store) { return store.release->is_released(); });
    if (retired.is_empty())
        return;
    // NB: A backup frame has no page/bitmap IDs in Paintable. Its dma-buf identity still identifies the old page's
    //     store, which a view may read after it has switched pages and while the Vulkan fallback shows the backup.
    struct DmaBufIdentity {
        u64 device { 0 };
        u64 inode { 0 };
    };
    Vector<DmaBufIdentity> identities_of_frames_that_views_show;
    bool knows_frame_of_every_view = true;
    for_each([&](PageHost& host) {
        for (auto* view : host.m_views) {
            auto paintable = view->current_paintable();
            auto const* dmabuf = paintable.has_value() ? paintable->shared_image_buffer->linux_dmabuf_handle() : nullptr;
            if (!dmabuf)
                continue;
            struct stat object_stat {};
            if (dmabuf->objects.is_empty() || fstat(dmabuf->objects.first().fd(), &object_stat) != 0) {
                knows_frame_of_every_view = false;
                continue;
            }
            identities_of_frames_that_views_show.append({ static_cast<u64>(object_stat.st_dev), static_cast<u64>(object_stat.st_ino) });
        }
    });
    if (!knows_frame_of_every_view)
        return;
    for (size_t i = retired.size(); i-- > 0;) {
        auto const& store = retired[i];
        if (identities_of_frames_that_views_show.contains([&](auto const& identity) { return identity.device == store.device && identity.inode == store.inode; }))
            continue;
        store.release->view_finished_reading();
        if (store.release->is_released())
            retired.remove(i);
    }
}

void PageHost::give_up_on_page_surface()
{
    m_page_surface_failed = true;
    hide_page_surface();
    have_qt_paint_page();
    // NB: This may run in a callback of the page surface, which cannot be destroyed until that returns.
    QTimer::singleShot(0, this, [this] { fall_back_from_page_surface(); });
}

// The page's window can still show frames that the compositor of the desktop cannot import itself, by drawing them in
// a swap chain of its own.
void PageHost::fall_back_from_page_surface()
{
    if (!m_page_surface)
        return;
    destroy_page_surface();
    create_vulkan_window();
    present_frame_of_shown_view();
    have_qt_paint_page();
    for (auto* view : m_views)
        emit view->image_overlay_needs_update();
}
#endif

void PageHost::update_vulkan_window_geometry()
{
    if (m_vulkan_window_container)
        m_vulkan_window_container->setGeometry(m_covered_widget->rect());
    update_vulkan_window_mask();
}

void PageHost::update_vulkan_window_mask()
{
    if (!m_vulkan_window || !m_vulkan_window_container)
        return;

    // On X11, the native window's bounding shape exposes the regions of hover-expanded chrome, with or without alpha
    // blending. Wayland instead uses the renderer's alpha output and empties the native window's input region
    // separately.
    auto size = m_vulkan_window_container->size();
    QRegion window_mask { QRect { QPoint { 0, 0 }, size } };

    if (m_shown_view && (QGuiApplication::platformName() == "xcb" || m_vulkan_window_supports_alpha_blending.value_or(false))) {
        if (m_shown_view->m_vertical_tab_overlay_left > 0)
            window_mask -= QRect { 0, 0, m_shown_view->m_vertical_tab_overlay_left, size.height() };
        if (m_shown_view->m_vertical_tab_overlay_right > 0)
            window_mask -= QRect { size.width() - m_shown_view->m_vertical_tab_overlay_right, 0, m_shown_view->m_vertical_tab_overlay_right, size.height() };
        if (m_shown_view->m_bookmarks_bar_overlay_height > 0)
            window_mask -= QRect { 0, 0, size.width(), m_shown_view->m_bookmarks_bar_overlay_height };
    }

    // QWindow interprets an empty mask as clearing the mask. Use a non-empty region outside the window to produce an
    // empty effective bounding shape when the overlay strips cover the entire window.
    if (window_mask.isEmpty() && !size.isEmpty())
        window_mask += QRect { size.width(), size.height(), 1, 1 };

    m_vulkan_window->setMask(window_mask);
}

void PageHost::update_vulkan_alpha_blending_support()
{
    if (m_vulkan_window_supports_alpha_blending.has_value())
        return;

    if (!m_vulkan_window)
        return;

    auto* physical_device = m_vulkan_window->physicalDevice();
    if (physical_device == VK_NULL_HANDLE)
        return;

    auto* surface = QVulkanInstance::surfaceForWindow(m_vulkan_window);
    if (surface == VK_NULL_HANDLE)
        return;

    VkSurfaceCapabilitiesKHR capabilities {};
    if (vkGetPhysicalDeviceSurfaceCapabilitiesKHR(physical_device, surface, &capabilities) != VK_SUCCESS)
        return;

    // Our transparent tab-column holes only reach the screen if the resolved swapchain format has alpha and the surface
    // supports per-pixel blending. QVulkanWindow picks a pre/post-multiplied mode when offered. On X11 it may instead
    // select INHERIT, where the window's ARGB visual and bounding mask provide the native compositing mechanism.
    auto color_format = m_vulkan_window->colorFormat();
    bool color_format_has_alpha = color_format == VK_FORMAT_B8G8R8A8_UNORM || color_format == VK_FORMAT_R8G8B8A8_UNORM;

    VkCompositeAlphaFlagsKHR blending_modes = VK_COMPOSITE_ALPHA_PRE_MULTIPLIED_BIT_KHR | VK_COMPOSITE_ALPHA_POST_MULTIPLIED_BIT_KHR;
    if (QGuiApplication::platformName() == "xcb")
        blending_modes |= VK_COMPOSITE_ALPHA_INHERIT_BIT_KHR;

    m_vulkan_window_supports_alpha_blending = color_format_has_alpha && (capabilities.supportedCompositeAlpha & blending_modes) != 0;

    // The window mask was computed while support was still unknown; refresh it now that any stored insets can apply.
    update_vulkan_window_mask();
}

}
