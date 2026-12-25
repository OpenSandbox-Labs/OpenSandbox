"""File-backed buffers for the built-in OpenSandbox Python runtime."""

import mmap
from pathlib import Path


def open_asset(path, *, copy_on_write=False, offset=0, length=0):
    """Map a non-empty /app or /deps file. Use as a context manager or close it."""
    # 只接受模板的只读文件；用户数据、凭证和可变工作盘不参与模板共享。
    asset = Path(path).resolve(strict=True)
    if not asset.is_relative_to("/app") and not asset.is_relative_to("/deps"):
        raise ValueError("Expected a template file under /app or /deps")
    access = mmap.ACCESS_COPY if copy_on_write else mmap.ACCESS_READ
    with asset.open("rb") as stream:
        # 单独映射可修改的小窗口，限制一次写入可能触发的私有拷贝范围。
        return mmap.mmap(stream.fileno(), length, access=access, offset=offset)
