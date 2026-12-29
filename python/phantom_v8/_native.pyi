from typing import List, Optional, Tuple

def engine_version() -> str: ...

def synthesize_drag_json(
    start_x: float,
    start_y: float,
    end_x: float,
    end_y: float,
    steps: int = 16,
    duration_ms: float = 320.0,
    seed: int = 42,
) -> str: ...

def derive_profile_from_archetype(archetype_path: str, proxy_ip: str) -> Tuple[str, int]: ...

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
    def eval_with_manifest_sync(
        self,
        code: str,
        timezone: Optional[str] = None,
        user_agent: Optional[str] = None,
        timeout_ms: Optional[int] = None,
    ) -> Tuple[str, str]: ...
    def enable_canary_from_manifest(self, manifest_json: str) -> None: ...
    def poll_canary_alerts(self) -> List[str]: ...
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
