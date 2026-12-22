const MB = 1024 * 1024;

export function formatSize(bytes: number): string {
  const mb = bytes / MB;
  if (mb < 10) return `${mb.toFixed(1)} MB`;
  if (mb < 1000) return `${Math.round(mb)} MB`;
  return `${(mb / 1024).toFixed(1)} GB`;
}

/** 剩余时间只给大概，精确到秒反而会来回跳。 */
export function formatEta(seconds: number): string {
  if (seconds < 10) return "马上就好";
  if (seconds < 60) return `约 ${Math.ceil(seconds / 10) * 10} 秒`;
  if (seconds < 3600) return `约 ${Math.ceil(seconds / 60)} 分钟`;
  return "1 小时以上";
}
