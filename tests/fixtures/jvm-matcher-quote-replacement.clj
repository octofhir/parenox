(ns matcher-quote-replacement
  (:require [clojure.string :as string])
  (:import [java.util.regex Matcher]))

;; The separator conversion from clojure-lsp.shared, with the separator as input.
(defn path-separators-to-system [path system-sep]
  (let [other-sep (if (= system-sep "/") "\\" "/")]
    (string/replace path
                    (re-pattern (Matcher/quoteReplacement other-sep))
                    (Matcher/quoteReplacement system-sep))))

(defn tagged-method-value []
  (let [quote-replacement ^[String] Matcher/quoteReplacement]
    (string/starts-with? "\\$" (quote-replacement "$"))))

(defn nullable-java-result []
  (string/starts-with? "abc" (System/getProperty "parenox.missing-property")))

(defn nullable-replacement-argument [namespace]
  (-> (string/replace namespace #"-" "_")
      (string/replace #"\." (Matcher/quoteReplacement (System/getProperty "file.separator")))))

(defn tagged-method-value-rejects-nil []
  (let [quote-replacement ^[String] Matcher/quoteReplacement]
    (quote-replacement nil)))

(defn guarded-replacement-argument []
  (when-some [separator (System/getProperty "file.separator")]
    (Matcher/quoteReplacement separator)))

(defn other-static-string-argument-can-be-nil []
  (Boolean/parseBoolean nil))
