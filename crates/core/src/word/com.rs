//! 极简 COM 晚绑定封装：只通过 IDispatch 调用已运行的 Office 类程序，
//! 不注册任何插件，也不依赖类型库。

use anyhow::{Result, anyhow, bail};
use std::time::Duration;
use windows::Win32::Foundation::{VARIANT_FALSE, VARIANT_TRUE};
use windows::Win32::System::Com::{
    CLSIDFromProgID, COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize, DISPATCH_FLAGS,
    DISPATCH_METHOD, DISPATCH_PROPERTYGET, DISPATCH_PROPERTYPUT, DISPPARAMS, EXCEPINFO, IDispatch,
};
use windows::Win32::System::Ole::GetActiveObject;
use windows::Win32::System::Variant::{
    VARIANT, VT_BOOL, VT_BSTR, VT_DISPATCH, VT_EMPTY, VT_ERROR, VT_I4, VariantClear,
};
use windows::core::{BSTR, GUID, IUnknown, Interface, PCWSTR};

/// 属性赋值必须用命名参数传入目标属性的 DISPID
const DISPID_PROPERTYPUT: i32 = -3;
/// 显式省略可选参数时使用的错误码
const DISP_E_PARAMNOTFOUND: i32 = 0x8002_0004u32 as i32;
/// 目标程序正忙：稍后重试即可
const RPC_E_CALL_REJECTED: i32 = 0x8001_0001u32 as i32;
const RPC_E_SERVERCALL_RETRYLATER: i32 = 0x8001_010Au32 as i32;
/// 当前线程已用其它模式初始化过 COM
const RPC_E_CHANGED_MODE: i32 = 0x8001_0106u32 as i32;
const RETRY_LIMIT: usize = 20;
const RETRY_INTERVAL: Duration = Duration::from_millis(100);

/// 初始化当前线程的 COM 单元，Drop 时成对释放
pub struct Apartment {
    release: bool,
}

impl Apartment {
    pub fn new() -> Result<Self> {
        let result = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        if result.0 == RPC_E_CHANGED_MODE {
            // 线程已经以其它模式初始化，COM 仍可调用，但不再增加引用计数
            return Ok(Self { release: false });
        }
        if result.is_err() {
            return Err(anyhow!("初始化 COM 失败：{result:?}"));
        }
        Ok(Self { release: true })
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        if self.release {
            unsafe { CoUninitialize() };
        }
    }
}

/// 传给 IDispatch 的实参
pub enum Value {
    Int(i32),
    Bool(bool),
    Text(String),
    Object(Dispatch),
    /// 占位的可选参数
    Missing,
}

impl Value {
    pub fn into_object(self) -> Result<Dispatch> {
        match self {
            Value::Object(dispatch) => Ok(dispatch),
            _ => bail!("返回值不是对象"),
        }
    }

    pub fn into_text(self) -> Result<String> {
        match self {
            Value::Text(text) => Ok(text),
            Value::Int(number) => Ok(number.to_string()),
            _ => bail!("返回值不是文本"),
        }
    }

    pub fn into_bool(self) -> Result<bool> {
        match self {
            Value::Bool(flag) => Ok(flag),
            Value::Int(number) => Ok(number != 0),
            _ => bail!("返回值不是布尔值"),
        }
    }
}

/// 一个 IDispatch 对象句柄
pub struct Dispatch {
    inner: IDispatch,
}

impl Clone for Dispatch {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
        }
    }
}

/// 依次尝试 Word 与 WPS 文字，返回应用对象与显示名称
pub fn attach() -> Result<(Dispatch, &'static str)> {
    for (prog_id, label) in [
        ("Word.Application", "Word"),
        ("KWps.Application", "WPS 文字"),
    ] {
        if let Some(dispatch) = active_object(prog_id) {
            return Ok((dispatch, label));
        }
    }
    bail!("未检测到正在运行的 Word 或 WPS 文字，请先打开文档后再试")
}

fn active_object(prog_id: &str) -> Option<Dispatch> {
    let wide: Vec<u16> = prog_id.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let clsid = CLSIDFromProgID(PCWSTR::from_raw(wide.as_ptr())).ok()?;
        let mut unknown: Option<IUnknown> = None;
        GetActiveObject(&clsid, None, &mut unknown).ok()?;
        Some(Dispatch {
            inner: unknown?.cast::<IDispatch>().ok()?,
        })
    }
}

impl Dispatch {
    fn dispid(&self, name: &str) -> Result<i32> {
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        let mut dispid = 0;
        unsafe {
            self.inner
                .GetIDsOfNames(
                    &GUID::zeroed(),
                    &PCWSTR::from_raw(wide.as_ptr()),
                    1,
                    0,
                    &mut dispid,
                )
                .map_err(|err| anyhow!("找不到「{name}」：{err}"))?;
        }
        Ok(dispid)
    }

    fn invoke(
        &self,
        name: &str,
        flags: DISPATCH_FLAGS,
        args: Vec<Value>,
        property_put: bool,
    ) -> Result<Value> {
        let dispid = self.dispid(name)?;
        // COM 要求实参逆序排列
        let mut values: Vec<VARIANT> = args.into_iter().rev().map(into_variant).collect();
        let mut named_dispid = [DISPID_PROPERTYPUT];
        let params = DISPPARAMS {
            rgvarg: values.as_mut_ptr(),
            rgdispidNamedArgs: if property_put {
                named_dispid.as_mut_ptr()
            } else {
                std::ptr::null_mut()
            },
            cArgs: values.len() as u32,
            cNamedArgs: u32::from(property_put),
        };
        let mut result = VARIANT::default();
        let mut exception: EXCEPINFO = unsafe { std::mem::zeroed() };
        let mut argument_error = 0u32;
        let outcome = retry(|| unsafe {
            self.inner.Invoke(
                dispid,
                &GUID::zeroed(),
                0,
                flags,
                &params,
                Some(&mut result),
                Some(&mut exception),
                Some(&mut argument_error),
            )
        });
        for value in values.iter_mut() {
            unsafe {
                let _ = VariantClear(value);
            }
        }
        outcome.map_err(|err| anyhow!("调用「{name}」失败：{err}"))?;
        if is_empty(&result) {
            return Ok(Value::Missing);
        }
        take_value(result)
    }

    /// 读取对象属性
    pub fn object(&self, name: &str) -> Result<Dispatch> {
        self.invoke(name, read_flags(), Vec::new(), false)?
            .into_object()
    }

    /// 读取文本属性
    pub fn text(&self, name: &str) -> Result<String> {
        self.invoke(name, read_flags(), Vec::new(), false)?
            .into_text()
    }

    /// 读取数值属性
    pub fn number(&self, name: &str) -> Result<i32> {
        let value = self.invoke(name, read_flags(), Vec::new(), false)?;
        match value {
            Value::Int(number) => Ok(number),
            _ => bail!("「{name}」不是数值"),
        }
    }

    /// 调用方法（也可以用来读取带索引的属性，例如 Fields.Item(1)）
    pub fn call(&self, name: &str, args: Vec<Value>) -> Result<Value> {
        self.invoke(name, read_flags(), args, false)
    }

    /// 给属性赋值
    pub fn set(&self, name: &str, value: Value) -> Result<()> {
        self.invoke(name, DISPATCH_PROPERTYPUT, vec![value], true)?;
        Ok(())
    }
}

fn read_flags() -> DISPATCH_FLAGS {
    DISPATCH_FLAGS(DISPATCH_METHOD.0 | DISPATCH_PROPERTYGET.0)
}

fn is_empty(variant: &VARIANT) -> bool {
    unsafe { variant.Anonymous.Anonymous.vt == VT_EMPTY }
}

fn retry<T>(mut call: impl FnMut() -> windows::core::Result<T>) -> windows::core::Result<T> {
    let mut attempt = 0;
    loop {
        match call() {
            Ok(value) => return Ok(value),
            Err(err) => {
                let code = err.code().0;
                let busy = matches!(code, RPC_E_CALL_REJECTED | RPC_E_SERVERCALL_RETRYLATER);
                if !busy || attempt >= RETRY_LIMIT {
                    return Err(err);
                }
                attempt += 1;
                std::thread::sleep(RETRY_INTERVAL);
            }
        }
    }
}

fn into_variant(value: Value) -> VARIANT {
    let mut variant = VARIANT::default();
    let kind = match value {
        Value::Int(_) => VT_I4,
        Value::Bool(_) => VT_BOOL,
        Value::Text(_) => VT_BSTR,
        Value::Object(_) => VT_DISPATCH,
        Value::Missing => VT_ERROR,
    };
    unsafe {
        // VARIANT 内部是 ManuallyDrop 包裹的联合体，必须显式解引用后再写入
        let inner = &mut *variant.Anonymous.Anonymous;
        inner.vt = kind;
        match value {
            Value::Int(number) => inner.Anonymous.lVal = number,
            Value::Bool(flag) => {
                inner.Anonymous.boolVal = if flag { VARIANT_TRUE } else { VARIANT_FALSE };
            }
            Value::Text(text) => {
                inner.Anonymous.bstrVal = std::mem::ManuallyDrop::new(BSTR::from(text.as_str()));
            }
            Value::Object(dispatch) => {
                inner.Anonymous.pdispVal = std::mem::ManuallyDrop::new(Some(dispatch.inner));
            }
            Value::Missing => inner.Anonymous.scode = DISP_E_PARAMNOTFOUND,
        }
    }
    variant
}

/// 读取返回值后立即释放 VARIANT 持有的引用
fn take_value(mut variant: VARIANT) -> Result<Value> {
    let outcome = value_of(&variant);
    unsafe {
        let _ = VariantClear(&mut variant);
    }
    outcome
}

fn value_of(variant: &VARIANT) -> Result<Value> {
    unsafe {
        let inner = &variant.Anonymous.Anonymous;
        if inner.vt == VT_BSTR {
            return Ok(Value::Text(inner.Anonymous.bstrVal.to_string()));
        }
        if inner.vt == VT_DISPATCH {
            let dispatch = (*inner.Anonymous.pdispVal)
                .clone()
                .ok_or_else(|| anyhow!("返回了空对象"))?;
            return Ok(Value::Object(Dispatch { inner: dispatch }));
        }
        if inner.vt == VT_I4 {
            return Ok(Value::Int(inner.Anonymous.lVal));
        }
        if inner.vt == VT_BOOL {
            return Ok(Value::Bool(
                inner.Anonymous.boolVal == VARIANT_TRUE,
            ));
        }
    }
    Err(anyhow!("不支持返回类型 {}", unsafe {
        variant.Anonymous.Anonymous.vt.0
    }))
}
