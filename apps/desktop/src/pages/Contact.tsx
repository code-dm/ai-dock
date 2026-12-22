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
import { ErrorText } from "../ui";

const QR_HINT: Record<string, string> = {
  wecom: "用微信扫码进群",
  personal: "用微信扫码加客服，由客服拉你进群",
  group: "用微信扫码进群",
};

/** 客服和交流群。用后台的配置；从来没有拿到过时用内置的。没有填写的项不显示。 */
export function ContactPanel() {
  const [data, setData] = useState<Contact | null>(null);
  const [error, setError] = useState<ErrorInfo | null>(null);

  useEffect(() => {
    getContact().then(
      (c) => setData(c ?? (builtin as Contact)),
      () => setData(builtin as Contact),
    );
  }, []);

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
            {s.wechat_qr_url && <Qr src={s.wechat_qr_url} alt="客服微信二维码" hint="用微信扫码加客服" />}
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
  // 应用可能一直开着，显示时再检查一次有没有过期
  const qr = g.qr && !(g.qr.expires_at && g.qr.expires_at * 1000 <= Date.now()) ? g.qr : null;
  return (
    <li>
      <strong>{g.name}</strong>
      {g.number && <p className="selectable num">群号 {g.number}</p>}
      {qr && <Qr src={qr.image_url} alt={`${g.name}二维码`} hint={QR_HINT[qr.kind] ?? "用微信扫码"} />}
      {!qr && !g.number && <p className="muted">请联系客服拉你进群</p>}
    </li>
  );
}

/** 二维码图片在网上，加载不出来时用文字代替。 */
function Qr({ src, alt, hint }: { src: string; alt: string; hint: string }) {
  const [broken, setBroken] = useState(false);
  if (broken) return <p className="muted small">二维码加载失败，请检查网络后重新打开这一页</p>;
  return (
    <figure className="qr">
      <img src={src} alt={alt} width={148} height={148} onError={() => setBroken(true)} />
      <figcaption className="muted small">{hint}</figcaption>
    </figure>
  );
}
