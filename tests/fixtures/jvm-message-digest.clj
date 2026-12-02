(ns jvm-message-digest
  (:import [java.math BigInteger]
           [java.security MessageDigest Provider Security]))

(defn md5 [^bytes data]
  (let [algorithm (MessageDigest/getInstance "MD5")
        raw (.digest algorithm data)]
    (format "%032x" (BigInteger. 1 raw))))

(defn named-provider [^String name]
  (.getDigestLength (MessageDigest/getInstance "SHA-256" name)))

(defn provider-instance [^Provider provider]
  (.getDigestLength (MessageDigest/getInstance "SHA-256" provider)))

(defn tagged-method-value [^String name]
  (let [make ^[String] MessageDigest/getInstance]
    (.getDigestLength (make name))))

(defn null-provider []
  (.getName (Security/getProvider "parenox-not-a-java-provider")))
