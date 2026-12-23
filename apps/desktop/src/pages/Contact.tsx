import { listen } from "@tauri-apps/api/event";
import { useEffect, useState } from "react";
import {
  getContact,
  openSupport,
  toError,
  type Contact,
  type ErrorInfo,
  type Group,
} from "../api";
import builtin from "../support.json";
import { Dialog, ErrorText } from "../ui";

const QR_HINT: Record<string, string> = {
  wecom: "用微信扫码进群",
  personal: "用微信扫码加客服，由客服拉你进群",
  group: "用微信扫码进群",
};

/** 后台的客服和交流群配置，后台改了会跟着更新；从来没有拿到过时用内置的。 */
function useContact(): Contact | null {
  const [data, setData] = useState<Contact | null>(null);
  useEffect(() => {
    const load = () =>
      getContact().then(
        (c) => setData(c ?? (builtin as Contact)),
        () => setData(builtin as Contact),
      );
    void load();
    const off = listen("config-changed", () => void load());
    return () => void off.then((f) => f());
  }, []);
  return data;
}

/** 群二维码；过期的不返回。应用可能一直开着，所以每次显示时都检查。 */
function validQr({ qr }: Group) {
  return qr && !(qr.expires_at && qr.expires_at * 1000 <= Date.now()) ? qr : null;
}

/** 工具页顶部的客服和交流群二维码，点一下放大。有多个群时放第一个能扫的，其余的在帮助页。 */
export function ContactCodes() {
  const data = useContact();
  const [open, setOpen] = useState<string | null>(null);
  if (!data) return null;

  const { wechat, wechat_qr_url, hours } = data.support;
  const group = data.groups.find(validQr);
  const groupQr = group && validQr(group);
  const codes: { label: string; title: string; src: string; hint: string; lines: string[] }[] = [];
  if (group && groupQr) {
    codes.push({
      label: "交流群",
      title: group.name,
      src: groupQr.image_url,
      hint: QR_HINT[groupQr.kind] ?? "用微信扫码",
      lines: group.number ? [`群号 ${group.number}`] : [],
    });
  }
  if (wechat_qr_url) {
    codes.push({
      label: "客服",
      title: "联系客服",
      src: wechat_qr_url,
      hint: "用微信扫码加客服",
      lines: [wechat && `客服微信 ${wechat}`, hours && `服务时间 ${hours}`].filter((v) => !!v) as string[],
    });
  }
  if (!codes.length) return null;
  const shown = codes.find((c) => c.label === open);

  return (
    <>
      <div className="codes">
        {codes.map((c) => (
          <button key={c.label} className="code" title="点一下放大" onClick={() => setOpen(c.label)}>
            <CodeImage key={c.src} src={c.src} alt="" size={108} fallback="加载失败" />
            {c.label}
            <span className="sr">二维码，点一下放大</span>
          </button>
        ))}
      </div>
      {shown && (
        <Dialog
          title={shown.title}
          onClose={() => setOpen(null)}
          actions={<button onClick={() => setOpen(null)}>关闭</button>}
        >
          <Qr key={shown.src} src={shown.src} alt={`${shown.label}二维码`} hint={shown.hint} size={260} />
          {shown.lines.map((l) => (
            <p key={l} className="selectable center">
              {l}
            </p>
          ))}
        </Dialog>
      )}
    </>
  );
}

/** 帮助页里完整的客服和交流群信息。没有填写的项不显示。 */
export function ContactPanel() {
  const data = useContact();
  const [error, setError] = useState<ErrorInfo | null>(null);

  if (!data) return null;
  const s = data.support;
  const rows = [
    ["客服微信", s.wechat],
    ["客服电话", s.phone],
    ["服务时间", s.hours],
  ].filter(([, v]) => v);
  const hasSupport = rows.length > 0 || s.wechat_qr_url || s.wecom_url;

  return (
    <>
      {hasSupport && (
        <section className="panel" aria-label="联系客服">
          <h2>联系客服</h2>
          <div className="contact">
            <dl>
              {rows.map(([k, v]) => (
                <div key={k} className="contents">
                  <dt>{k}</dt>
                  <dd className="selectable">{v}</dd>
                </div>
              ))}
            </dl>
            {s.wechat_qr_url && (
              <Qr key={s.wechat_qr_url} src={s.wechat_qr_url} alt="客服微信二维码" hint="用微信扫码加客服" />
            )}
          </div>
          {s.wecom_url && (
            <button
              onClick={() => {
                setError(null);
                openSupport().catch((e) => setError(toError(e)));
              }}
            >
              在线咨询
            </button>
          )}
          {error && <ErrorText error={error} />}
        </section>
      )}
      {data.groups.length > 0 && (
        <section className="panel" aria-label="交流群">
          <h2>交流群</h2>
          <ul className="groups">
            {data.groups.map((g, i) => (
              <GroupItem key={i} group={g} />
            ))}
          </ul>
        </section>
      )}
    </>
  );
}

function GroupItem({ group: g }: { group: Group }) {
  const qr = validQr(g);
  return (
    <li>
      <strong>{g.name}</strong>
      {g.number && <p className="selectable num">群号 {g.number}</p>}
      {qr && <Qr key={qr.image_url} src={qr.image_url} alt={`${g.name}二维码`} hint={QR_HINT[qr.kind] ?? "用微信扫码"} />}
      {!qr && !g.number && <p className="muted">请联系客服拉你进群</p>}
    </li>
  );
}

function Qr({ src, alt, hint, size = 148 }: { src: string; alt: string; hint: string; size?: number }) {
  return (
    <figure className="qr">
      <CodeImage src={src} alt={alt} size={size} fallback="二维码加载失败，请检查网络后重新打开" />
      <figcaption className="muted small">{hint}</figcaption>
    </figure>
  );
}

/** 二维码图片在网上，加载不出来时用文字代替。换图片时用 key 重新加载。 */
function CodeImage(props: { src: string; alt: string; size: number; fallback: string }) {
  const { src, alt, size, fallback } = props;
  const [broken, setBroken] = useState(false);
  if (broken) {
    return (
      <span className="code-img broken" style={{ width: size, height: size }}>
        {fallback}
      </span>
    );
  }
  return <img className="code-img" src={src} alt={alt} width={size} height={size} onError={() => setBroken(true)} />;
}
