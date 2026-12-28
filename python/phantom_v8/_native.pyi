from typing import Optional

def engine_version() -> str: ...

class PhantomEngine:
    def __init__(self, workers: int = 2, slots_per_worker: int = 4) -> None: ...
    def eval_sync(
        self,
        code: str,
        timezone: Optional[str] = None,
        user_agent: Optional[str] = None,
        timeout_ms: Optional[int] = None,
    ) -> str: ...
    async def eval_async(
        self,
        code: str,
        timezone: Optional[str] = None,
        user_agent: Optional[str] = None,
        timeout_ms: Optional[int] = None,
    ) -> str: ...
    def load_html_sync(
        self,
        html: str,
        after_js: Optional[str] = None,
        timezone: Optional[str] = None,
        user_agent: Optional[str] = None,
        timeout_ms: Optional[int] = None,
    ) -> str: ...
    async def load_html_async(
        self,
        html: str,
        after_js: Optional[str] = None,
        timezone: Optional[str] = None,
        user_agent: Optional[str] = None,
        timeout_ms: Optional[int] = None,
    ) -> str: ...
