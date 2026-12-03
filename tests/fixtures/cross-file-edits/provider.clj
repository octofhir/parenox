(ns provider)

(defn read-value {:t/sig '[number? :-> number?]} [_]
  10)

(defn stable-value {:t/sig '[number? :-> number?]} [value]
  value)
