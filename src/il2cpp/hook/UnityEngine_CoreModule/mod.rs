pub mod Texture2D;
pub mod Resources;
pub mod Sprite;
pub mod Object;
pub mod Application;
pub mod Material;
mod AsyncOperation;
pub mod GameObject;
pub mod Texture;
pub mod RenderTexture;
pub mod Graphics;
pub mod Behaviour;
pub mod Component;
pub mod UnityAction;
#[cfg(target_os = "android")]
pub mod SystemInfo;
#[cfg(target_os = "android")]
pub mod TouchScreenKeyboard;

#[cfg(target_os = "android")]
#[path = "TouchScreenKeyboardType.rs"]
mod touch_screen_keyboard_type;
#[cfg(target_os = "android")]
pub use touch_screen_keyboard_type::TouchScreenKeyboardType;

pub mod RectTransform;
pub mod Transform;
pub mod RectOffset;
pub mod Camera;
pub mod Shader;
#[cfg(target_os = "windows")]
pub mod QualitySettings;
pub mod Screen;
pub mod SceneManager;
pub mod Scene;

pub const HideFlags_DontUnloadUnusedAsset: i32 = 32;

pub const TextureFormat_RGBA32: i32 = 4;

pub const FullScreenMode_ExclusiveFullScreen: i32 = 0;
pub const FullScreenMode_FullScreenWindow: i32 = 1;
pub const FullScreenMode_Windowed: i32 = 3;

#[cfg(target_os = "android")]
pub const GraphicsDeviceType_Vulkan: i32 = 21;

pub fn init() {
    get_assembly_image_or_return!(image, "UnityEngine.CoreModule.dll");

    Texture2D::init(image);
    Resources::init(image);
    Sprite::init(image);
    Object::init(image);
    Application::init(image);
    Material::init(image);
    AsyncOperation::init(image);
    GameObject::init(image);
    Texture::init(image);
    RenderTexture::init(image);
    Graphics::init(image);
    Behaviour::init(image);
    Component::init(image);
    UnityAction::init(image);
    RectTransform::init(image);
    Transform::init(image);
    RectOffset::init(image);
    SceneManager::init(image);
    Scene::init(image);
    Camera::init(image);
    Shader::init(image);
    Screen::init(image);

    #[cfg(target_os = "android")]
    {
        SystemInfo::init(image);
        TouchScreenKeyboard::init(image);
    }

    #[cfg(target_os = "windows")]
    {
        QualitySettings::init(image);
    }
}
