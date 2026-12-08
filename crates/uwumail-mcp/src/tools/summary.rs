//! The one sentence an approval shows on the person's devices, in their language.

/// The sentence for `kind`, with `{c}` (the connection), `{to}`, `{subject}`, `{n}`, `{title}` and
/// `{answer}` filled in. Subjects and titles come from others: the push shows them as plain text.
pub(crate) fn text(language: &str, kind: &str, vars: &[(&str, &str)]) -> String {
    let template = template(language, kind).or_else(|| template("en", kind)).unwrap_or("{c} asks for your yes");
    let mut out = template.to_owned();
    for (name, value) in vars {
        let value: String = value.chars().filter(|c| !c.is_control()).collect();
        let value = if *name == "to" { shortened_list(&value) } else { value.chars().take(120).collect() };
        out = out.replace(&format!("{{{name}}}"), &value);
    }
    out
}

/// A list of addresses that fits the push: as many as fit in 120 characters, then how many more.
fn shortened_list(list: &str) -> String {
    if list.chars().count() <= 120 {
        return list.to_owned();
    }
    let all: Vec<&str> = list.split(", ").collect();
    let mut out = String::new();
    let mut shown = 0;
    for address in &all {
        if out.chars().count() + address.chars().count() > 100 && shown > 0 {
            break;
        }
        if shown > 0 {
            out.push_str(", ");
        }
        out.extend(address.chars().take(100));
        shown += 1;
    }
    if shown < all.len() {
        out.push_str(&format!(" +{}", all.len() - shown));
    }
    out
}

fn template(language: &str, kind: &str) -> Option<&'static str> {
    Some(match (language, kind) {
        ("de", "send") => "{c} möchte eine Mail an {to} senden: {subject}",
        ("de", "delete") => "{c} möchte {n} Mails endgültig löschen",
        ("de", "emptyTrash") => "{c} möchte den Papierkorb leeren ({n} Mails)",
        ("de", "vacation") => "{c} möchte die Abwesenheitsnotiz einstellen",
        ("de", "vacationOff") => "{c} möchte die Abwesenheitsnotiz ausschalten",
        ("de", "invite") => "{c} möchte {to} zu „{title}“ einladen",
        ("de", "respond") => "{c} möchte auf die Einladung „{title}“ antworten: {answer}",
        ("de", "cancel") => "{c} möchte „{title}“ für {to} absagen",
        ("de", "prmDelete") => "{c} möchte {n} Einträge zu Personen löschen",
        ("en", "send") => "{c} wants to send a mail to {to}: {subject}",
        ("en", "delete") => "{c} wants to delete {n} mails for good",
        ("en", "emptyTrash") => "{c} wants to empty the Trash ({n} mails)",
        ("en", "vacation") => "{c} wants to set the vacation reply",
        ("en", "vacationOff") => "{c} wants to switch the vacation reply off",
        ("en", "invite") => "{c} wants to invite {to} to \"{title}\"",
        ("en", "respond") => "{c} wants to answer the invitation \"{title}\": {answer}",
        ("en", "cancel") => "{c} wants to cancel \"{title}\" for {to}",
        ("en", "prmDelete") => "{c} wants to delete {n} entries about people",
        ("fr", "send") => "{c} veut envoyer un mail à {to} : {subject}",
        ("fr", "delete") => "{c} veut supprimer définitivement {n} mails",
        ("fr", "emptyTrash") => "{c} veut vider la corbeille ({n} mails)",
        ("fr", "vacation") => "{c} veut définir la réponse d'absence",
        ("fr", "vacationOff") => "{c} veut désactiver la réponse d'absence",
        ("fr", "invite") => "{c} veut inviter {to} à « {title} »",
        ("fr", "respond") => "{c} veut répondre à l'invitation « {title} » : {answer}",
        ("fr", "cancel") => "{c} veut annuler « {title} » pour {to}",
        ("fr", "prmDelete") => "{c} veut supprimer {n} entrées sur des personnes",
        ("nl", "send") => "{c} wil een mail sturen naar {to}: {subject}",
        ("nl", "delete") => "{c} wil {n} mails definitief verwijderen",
        ("nl", "emptyTrash") => "{c} wil de prullenbak legen ({n} mails)",
        ("nl", "vacation") => "{c} wil het afwezigheidsbericht instellen",
        ("nl", "vacationOff") => "{c} wil het afwezigheidsbericht uitzetten",
        ("nl", "invite") => "{c} wil {to} uitnodigen voor \"{title}\"",
        ("nl", "respond") => "{c} wil de uitnodiging \"{title}\" beantwoorden: {answer}",
        ("nl", "cancel") => "{c} wil \"{title}\" afzeggen voor {to}",
        ("nl", "prmDelete") => "{c} wil {n} items over personen verwijderen",
        ("ja", "send") => "{c} が {to} へメールを送信しようとしています: {subject}",
        ("ja", "delete") => "{c} が {n} 件のメールを完全に削除しようとしています",
        ("ja", "emptyTrash") => "{c} がゴミ箱を空にしようとしています（{n} 件）",
        ("ja", "vacation") => "{c} が不在通知を設定しようとしています",
        ("ja", "vacationOff") => "{c} が不在通知をオフにしようとしています",
        ("ja", "invite") => "{c} が {to} を「{title}」に招待しようとしています",
        ("ja", "respond") => "{c} が招待「{title}」に返信しようとしています: {answer}",
        ("ja", "cancel") => "{c} が {to} の「{title}」をキャンセルしようとしています",
        ("ja", "prmDelete") => "{c} が人物のメモ {n} 件を削除しようとしています",
        ("zh", "send") => "{c} 想要向 {to} 发送邮件：{subject}",
        ("zh", "delete") => "{c} 想要永久删除 {n} 封邮件",
        ("zh", "emptyTrash") => "{c} 想要清空废纸篓（{n} 封邮件）",
        ("zh", "vacation") => "{c} 想要设置自动回复",
        ("zh", "vacationOff") => "{c} 想要关闭自动回复",
        ("zh", "invite") => "{c} 想要邀请 {to} 参加“{title}”",
        ("zh", "respond") => "{c} 想要回复邀请“{title}”：{answer}",
        ("zh", "cancel") => "{c} 想要为 {to} 取消“{title}”",
        ("zh", "prmDelete") => "{c} 想要删除 {n} 条人物记录",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filled_in_and_falls_back() {
        assert_eq!(
            text("de", "send", &[("c", "Claude"), ("to", "sam@example.net"), ("subject", "Re: Rechnung")]),
            "Claude möchte eine Mail an sam@example.net senden: Re: Rechnung"
        );
        assert_eq!(text("xx", "delete", &[("c", "Bot"), ("n", "3")]), "Bot wants to delete 3 mails for good");
        assert_eq!(
            text("en", "send", &[("c", "A"), ("to", "b"), ("subject", "x\r\ny")]),
            "A wants to send a mail to b: xy"
        );
        let many: Vec<String> = (0..20).map(|n| format!("person{n}@example.net")).collect();
        let text = text("en", "send", &[("c", "A"), ("to", &many.join(", ")), ("subject", "s")]);
        assert!(text.contains(" +"), "{text}");
        assert!(text.contains("person0@example.net"), "{text}");
    }
}
